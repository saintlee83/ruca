use super::{Cache, Index, Syntax};
use crate::egui::{Context, text::LayoutJob};
use std::{
    path::Path,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

#[test]
fn a_bracket_beside_the_cursor_finds_its_partner() {
    let index = Index::build("f(a[1], {b})", Syntax::Plain);
    assert_eq!(index.pair(2), Some([1, 11]));
    assert_eq!(index.pair(12), Some([1, 11]));
    assert_eq!(index.pair(4), Some([3, 5]));
    assert_eq!(index.pair(9), Some([8, 10]));
    assert_eq!(Index::build("(open", Syntax::Plain).pair(1), None);
    assert_eq!(Index::build("plain", Syntax::Plain).pair(2), None);
}

#[test]
fn touching_pairs_prefer_the_right_bracket_then_the_nearest_complete_outer_pair() {
    let index = Index::build("a([α]  [b])z", Syntax::Plain);
    for (caret, pair, target) in [
        (0, None, Some(1)),
        (1, Some([1, 10]), Some(10)),
        (2, Some([2, 4]), Some(4)),
        (4, Some([2, 4]), Some(2)),
        (5, Some([2, 4]), Some(2)),
        (6, Some([1, 10]), Some(10)),
        (7, Some([7, 9]), Some(9)),
        (10, Some([1, 10]), Some(1)),
        (11, Some([1, 10]), Some(1)),
        (12, None, None),
    ] {
        assert_eq!(index.pair(caret), pair, "at {caret}");
        assert_eq!(index.jump(caret), target, "at {caret}");
    }
    assert_eq!(Index::build("()[]", Syntax::Plain).pair(2), Some([2, 3]));
    assert_eq!(Index::build("()", Syntax::Plain).jump(1), Some(0));
    let broken = Index::build("([)]", Syntax::Plain);
    assert_eq!(broken.pair(1), Some([0, 2]));
    assert_eq!(broken.pair(4), None);
    assert_eq!(
        Index::build("([ ]   [x )", Syntax::Plain).pair(8),
        Some([0, 10])
    );
}

#[test]
fn strings_comments_regex_and_literals_do_not_supply_code_brackets() {
    for (file, inner) in [
        (
            "foo.rs",
            r###"r##"a" )"# ])"##, ']', "한글\")", /* ) /* ) */ ) */"###,
        ),
        ("foo.rs", "fn borrow<'a> // ( ] }\r\n 'a '한' '\\u{1234}'"),
        (
            "test.ts",
            "const re = /[()\\]]+/g; const x = '})'; /* ( */ // )\n",
        ),
        ("test.ts", "`(literal) 가\\` )`"),
        ("app.go", "`raw ) ]` // )\n"),
        ("file.PY", "''' ] \n ( ) ''' # )\n \"escaped \\\" )\""),
        ("file.toml", "\"\"\"( ]\n)\"\"\" # )\n"),
        ("schema.sql", "'Bob''s ( }' -- )\n"),
        ("main.c", "/* ) */ ']' \"(a])\""),
        ("items.json", "\" ) [ ] \\\" }\""),
        ("guide.md", "`foo(]` <!-- ) -->"),
    ] {
        let syntax = Syntax::for_file(Path::new(file));
        let source = format!("({inner} )");
        let index = Index::build(&source, syntax);
        let end = source.chars().count() - 1;
        assert_eq!(index.pair(0), Some([0, end]), "{file}: {inner}");
        assert_eq!(index.pair(end + 1), Some([0, end]), "{file}: {inner}");
        assert_eq!(Index::build(inner, syntax).jump(0), None, "{file}: {inner}");
    }
}

#[test]
fn javascript_templates_distinguish_expression_braces_and_literal_braces() {
    let text = "`한글 ] ${fn(` ) ${arg[0]}`) } )` / (count)";
    let index = Index::build(text, Syntax::JavaScript);
    let at = |s: &str| text[..text.find(s).unwrap()].chars().count();
    assert_eq!(index.pair(at("]")), None);
    assert_eq!(index.pair(at("{fn")), Some([at("{fn"), at("} )")]));
    assert_eq!(index.pair(at("[0")), Some([at("[0"), at("]}")]));
    assert_eq!(
        index.pair(at("(count")),
        Some([at("(count"), text.chars().count() - 1])
    );
}

#[test]
fn large_index_reaches_across_the_document_and_reuses_it_after_reflow() {
    let ctx = Context::default();
    let mut cache = Cache::default();
    let body = "한글🌳".repeat(100_000);
    let text = format!("({body})");
    let job = Arc::new(LayoutJob {
        text,
        ..Default::default()
    });
    let key = cache.key(&job, Syntax::Rust);
    let until = Instant::now() + Duration::from_secs(10);
    let index = loop {
        if let Some(index) = cache.lookup(&ctx, &job, Syntax::Rust, key) {
            break index;
        }
        assert!(Instant::now() < until);
        std::thread::yield_now();
    };
    assert_eq!(index.pair(0), Some([0, 300_001]));
    assert_eq!(index.jump(300_002), Some(0));
    let first = cache.work.as_ref().unwrap().1.clone();
    let reflow = Arc::new((*job).clone());
    let same = cache.key(&reflow, Syntax::Rust);
    assert_eq!(key, same);
    assert!(cache.lookup(&ctx, &reflow, Syntax::Rust, same).is_some());
    assert!(Arc::ptr_eq(&first, &cache.work.as_ref().unwrap().1));
}

#[test]
fn stale_work_cannot_move_the_cursor_after_a_same_length_edit() {
    let mut cache = Cache::default();
    let ctx = Context::default();
    let job = |text: &str| {
        Arc::new(LayoutJob {
            text: text.into(),
            ..Default::default()
        })
    };
    let previous = job("ab()");
    let key = cache.key(&previous, Syntax::Plain);
    let pending = Arc::new(OnceLock::new());
    cache.work = Some((key, pending.clone()));
    let changed = job("(ab)");
    let next = cache.key(&changed, Syntax::Plain);
    assert!(cache.lookup(&ctx, &changed, Syntax::Plain, next).is_none());
    assert!(
        pending
            .set(Index::build(&previous.text, Syntax::Plain))
            .is_ok()
    );
    let current = cache.lookup(&ctx, &changed, Syntax::Plain, next).unwrap();
    assert_eq!(current.pair(0), Some([0, 3]));
}

#[test]
fn incomplete_constructs_and_deep_mixed_nesting_need_no_recursion() {
    let repeats = 20_000;
    let open = "([{".repeat(repeats);
    let close = "}])".repeat(repeats);
    let text = format!("{open}a{close}");
    let index = Index::build(&text, Syntax::Rust);
    assert_eq!(index.pair(0), Some([0, text.len() - 1]));
    assert_eq!(
        index.pair(open.len()),
        Some([open.len() - 1, open.len() + 1])
    );

    let raw = "R\"tag(unfinished text ".repeat(repeats);
    assert_eq!(Index::build(&raw, Syntax::Cpp).jump(0), None);
    let code = format!("const partial = /[{}]/\n(fn)", "/[".repeat(repeats));
    let index = Index::build(&code, Syntax::JavaScript);
    assert_eq!(index.jump(0), Some(code.len() - 4));
    let partial = format!("const partial = {}\n(fn)", "/[".repeat(repeats));
    let index = Index::build(&partial, Syntax::JavaScript);
    assert_eq!(index.jump(0), partial.find('['));
    assert_eq!(
        index.pair(partial.len() - 4),
        Some([partial.len() - 4, partial.len() - 1])
    );
    let fence = "`".repeat(repeats);
    let unclosed = format!("{fence}([{}])", &fence[1..]);
    assert_eq!(Index::build(&unclosed, Syntax::Markup).jump(0), None);
}

#[test]
fn leaving_the_editor_cancels_the_jump_and_evicts_the_finished_index() {
    use crate::egui::{
        Id,
        cache::CacheTrait,
        text::{CCursor, CCursorRange},
    };
    let job = Arc::new(LayoutJob::default());
    let mut cache = Cache::default();
    let key = cache.key(&job, Syntax::Plain);
    let pending = Arc::new(OnceLock::new());
    let owner = Id::new("editor");
    cache.work = Some((key, pending.clone()));
    cache.jump = Some((owner, key, CCursorRange::one(CCursor::new(0))));
    cache.composing = Some(owner);
    cache.update();
    assert!(cache.jump.is_none() && cache.composing.is_none());
    assert_eq!(cache.len(), 1);
    assert!(pending.set(Index::default()).is_ok());
    cache.update();
    assert_eq!(cache.len(), 0);
}

#[test]
fn javascript_division_after_keyword_like_names_keeps_the_right_operand() {
    for file in ["app.js", "app.ts"] {
        let syntax = Syntax::for_file(Path::new(file));
        for name in [
            "myreturn",
            "rethrow",
            "_return",
            "$throw",
            "한글return",
            "obj.return",
            "obj?.throw",
            "obj . return",
            "obj. /* member */ throw",
        ] {
            let code = format!("{name} / (a + b)");
            let start = name.chars().count() + 3;
            let index = Index::build(&code, syntax);
            assert_eq!(index.pair(start), Some([start, start + 6]), "{code}");
            assert_eq!(index.jump(start), Some(start + 6), "{code}");
        }
        for code in [
            "return /[(]/.test(x)",
            "if (ok) throw /[)]/.test(y)",
            "{return /[(]/.test(z)",
        ] {
            let index = Index::build(code, syntax);
            assert_eq!(
                index.jump(code.find('/').unwrap()),
                code.rfind('('),
                "{code}"
            );
        }
    }
}

#[test]
fn yaml_plain_scalar_quotes_do_not_swallow_later_flow_collections() {
    for file in ["file.yaml", "file.YML"] {
        let syntax = Syntax::for_file(Path::new(file));
        for value in [
            "don't panic",
            "6\" tall",
            "a'b\"c",
            "'don''t ] panic'",
            "\"ignore [ and \\\" ]\"",
            "'multi\n  line [ ]'",
            "언어's 예시",
        ] {
            let code = format!("message: {value}\nvalues: [1,2]");
            let start = code.chars().count() - 5;
            let index = Index::build(&code, syntax);
            assert_eq!(index.pair(start), Some([start, start + 4]), "{code}");
            assert_eq!(index.jump(0), Some(start), "{code}");
        }
        let yaml = "items: ['a ]', {x: \"}\"}, 'c''d }'] # [";
        let index = Index::build(yaml, syntax);
        assert_eq!(index.pair(7), Some([7, yaml.rfind(']').unwrap()]));
    }
}

#[test]
fn shell_hash_expansions_and_embedded_words_are_not_comments() {
    for file in ["main.sh", "build.bash", "login.zsh", "Makefile.sh"] {
        let syntax = Syntax::for_file(Path::new(file));
        for prefix in ["echo ", "printf %s "] {
            for arg in [
                "${value#prefix}",
                "foo#tag",
                r"word\ #tag",
                "$#",
                "${#items[@]}",
                "${value##prefix}",
            ] {
                let code = format!("{prefix}{arg}; echo $(date) # $(ignored)");
                let at = code.find("(date)").unwrap();
                let index = Index::build(&code, syntax);
                assert_eq!(index.pair(at), Some([at, at + 5]), "{file} {code}");
                assert_eq!(index.pair(code.rfind('(').unwrap()), None, "{code}");
                if let Some(brace) = code.find('{') {
                    assert_eq!(index.jump(brace), code.find('}'), "{code}");
                }
            }
        }
    }
}

#[test]
fn cpp_digit_separators_leave_following_calls_and_character_literals_distinct() {
    for file in ["main.cpp", "lib.hpp", "test.cxx", "a.cc", "main.c"] {
        let syntax = Syntax::for_file(Path::new(file));
        for number in [
            "1'000",
            "3.14'159",
            "0xFF'AA",
            "0b1010'0011",
            "1'000'000'000",
        ] {
            let code = format!("auto n = {number}; consume(n); char close = ')'; done();");
            let at = code.find('(').unwrap();
            let index = Index::build(&code, syntax);
            assert_eq!(index.pair(at), Some([at, at + 2]), "{file}: {code}");
            assert_eq!(index.jump(at + 4), code.rfind('('), "{code}");
        }
    }
}

#[test]
fn ambiguous_punctuation_does_not_hide_the_remaining_source() {
    for (name, input) in [
        ("file.sh", r"echo 'path\' \#literal \)"),
        ("file.sh", "echo ${foo#bar} ${#items} $#"),
        ("file.md", "A literal ` in the text"),
        ("file.md", "Two consecutive `` in the text"),
        (
            "main.cpp",
            r#"auto text = R"tag(unterminated " ] )tag"; auto ch = u8')';"#,
        ),
        ("main.rs", "fn with_lifetime<'a>(x: &'a str) {}"),
        ("main.py", "# ' unmatched"),
        ("main.ts", "let x = obj?.throw / (i + 1);"),
    ] {
        let code = format!("{input}\nnext(한글)");
        let at = code[..code.rfind('(').unwrap()].chars().count();
        let index = Index::build(&code, Syntax::for_file(Path::new(name)));
        assert_eq!(index.pair(at), Some([at, at + 3]), "{name}: {code}");
    }
}

#[test]
fn typescript_postfix_assertions_and_unterminated_regex_keep_later_expressions() {
    for input in [
        "value! / (a + b)",
        "value!! / (a + b) / denominator",
        "get()! / (a + b) / other!",
        "call<T> / (a + b)",
        "const incomplete = / (a + b)",
    ] {
        let at = input.find("(a").unwrap();
        let index = Index::build(input, Syntax::for_file(Path::new("app.ts")));
        assert_eq!(index.pair(at), Some([at, at + 6]), "{input}");
    }
    for input in ["if (!/[(]/.test(x)) {}", "let fn = x => /[)]/.test(x)"] {
        let at = input.find("(x)").unwrap();
        assert_eq!(
            Index::build(input, Syntax::JavaScript).pair(at),
            Some([at, at + 2])
        );
    }
}

#[test]
fn csharp_verbatim_quotes_do_not_escape_their_closing_delimiter_with_backslashes() {
    for literal in [
        r#"@"C:\temp\""#,
        r#"@"a ""quoted )"" traversal\""#,
        r#"@"a ""quoted )"" and (text""""#,
        "@\"first\nsecond ]\"",
        r#"$@"C:\temp\""#,
        r#"@$"C:\temp\""#,
    ] {
        let code = format!("var path = {literal}; consume(n);");
        let at = code.rfind('(').unwrap();
        let index = Index::build(&code, Syntax::for_file(Path::new("main.cs")));
        assert_eq!(index.pair(at), Some([at, at + 2]), "{code}");
        assert_eq!(index.jump(0), Some(at), "{code}");
    }
}

#[test]
fn speculative_literals_without_a_closer_retain_later_delimiters() {
    for (path, prefix) in [
        ("incomplete.cs", "var incomplete = @\""),
        ("incomplete.ts", "const bad = /["),
        ("incomplete.ts", "const bad = `"),
        ("incomplete.py", "text = '''"),
        ("incomplete.go", "s := `"),
        ("incomplete.yaml", "message: '"),
    ] {
        let code = format!("{prefix} unfinished\nnext(value)");
        let at = code.find('(').unwrap();
        let index = Index::build(&code, Syntax::for_file(Path::new(path)));
        assert_eq!(index.pair(at), Some([at, at + 6]), "{code}");
        assert_eq!(index.jump(at + 6), Some(at), "{code}");
    }
}

#[test]
fn shell_double_quotes_keep_substitutions_but_hide_literal_and_escaped_brackets() {
    let source =
        r#"echo "문자 ( ) \$(literal) $(date) ${x} $(echo "${arg}") $((1 + (2)))" '$(opaque)'"#;
    let index = Index::build(source, Syntax::for_file(Path::new("demo.sh")));
    let at = |s: &str| source[..source.find(s).unwrap()].chars().count();
    for token in ["(date)", "{x}", "{arg}", "(2)"] {
        let start = at(token);
        assert_eq!(
            index.pair(start),
            Some([start, start + token.len() - 1]),
            "{token}"
        );
    }
    assert_eq!(index.jump(at("(echo")), Some(at(") $((")));
    assert_eq!(index.jump(at("((1")), Some(at(")))") + 2));
    for literal in ["( )", "(literal)", "(opaque)"] {
        assert_eq!(index.pair(at(literal)), None, "{literal}");
    }
}

#[test]
fn sql_standard_literals_use_doubled_quotes_and_treat_backslashes_as_text() {
    let source = r#"SELECT 'C:\', consume(n), 'don''t )', "id""(", "path\", more(x), 'later' "#;
    let index = Index::build(source, Syntax::for_file(Path::new("table.sql")));
    let first = source.find("(n)").unwrap();
    let last = source.find("(x)").unwrap();
    assert_eq!(index.jump(0), Some(first));
    assert_eq!(index.pair(first), Some([first, first + 2]));
    assert_eq!(index.jump(first + 4), Some(last));
    assert_eq!(index.pair(last), Some([last, last + 2]));
}

#[test]
fn swift_block_comments_keep_nested_pairs_out_of_the_surrounding_call() {
    let source = "call(/* one /* nested */ ) [ ] */ value)";
    let index = Index::build(source, Syntax::for_file(Path::new("main.swift")));
    assert_eq!(index.pair(4), Some([4, source.len() - 1]));
    assert_eq!(index.jump(source.len()), Some(4));
}

#[test]
fn unsupported_grammars_leave_brackets_available() {
    for file in ["demo.kt", "demo.rb", "demo.vue", "demo.ps1", "demo.php"] {
        let syntax = Syntax::for_file(Path::new(file));
        assert!(syntax == Syntax::Plain);
        assert_eq!(Index::build("# // f(x)", syntax).pair(6), Some([6, 8]));
    }
}

#[test]
fn python_interpolations_keep_code_but_skip_doubled_braces_and_literal_text() {
    for prefix in ["f", "F", "rf", "Fr"] {
        for quote in ["\"", "'", "\"\"\""] {
            let source = format!(
                "{prefix}{quote}한글 (literal) {{{{escaped[1]}}}} {{items[0]}}{{row[key]}} {quote}"
            );
            let index = Index::build(&source, Syntax::Python);
            let at = |text: &str| source[..source.find(text).unwrap()].chars().count();
            assert_eq!(index.pair(at("(literal")), None, "{source}");
            assert_eq!(index.pair(at("[1]")), None, "{source}");
            assert_eq!(index.jump(0), Some(at("{items")), "{source}");
            assert_eq!(index.jump(at("{items")), Some(at("}{row")), "{source}");
            assert_eq!(
                index.pair(at("[0]")),
                Some([at("[0]"), at("[0]") + 2]),
                "{source}"
            );
            assert_eq!(
                index.pair(at("[key]")),
                Some([at("[key]"), at("[key]") + 4]),
                "{source}"
            );
        }
    }
    let source = r#"f"{data['key)'][0]} {f'{items[1]}'}""#;
    let at = source.find("[1]").unwrap();
    assert_eq!(
        Index::build(source, Syntax::Python).pair(at),
        Some([at, at + 2])
    );
}

#[test]
fn shell_heredoc_quotes_cannot_hide_following_commands_or_expose_comment_brackets() {
    for (word, end) in [
        ("EOF", "EOF"),
        ("'EOF'", "EOF"),
        ("\"EOF\"", "EOF"),
        ("-EOF", "\tEOF"),
        (r"\EOF", "EOF"),
    ] {
        let source =
            format!("cat <<{word}\nit's ) literal text\n{end}\necho $(date) # (comment) '\n");
        let index = Index::build(&source, Syntax::Shell);
        let at = source.find("(date)").unwrap();
        assert_eq!(index.pair(at), Some([at, at + 5]), "{source}");
        assert_eq!(index.pair(source.rfind('(').unwrap()), None, "{source}");
    }
    let code = "echo $((n << shift))\ncat <<< 'here'\necho $(date) # (comment)";
    let index = Index::build(code, Syntax::Shell);
    assert_eq!(index.pair(code.rfind('(').unwrap()), None);
}

#[test]
fn csharp_holes_and_escaped_braces_keep_their_own_string_rules() {
    let cases = [
        r#"var text = $"literal [none] {{hidden}} {items[0]}";"#,
        r#"var text = $@"한글 ""[none]"" {items[0]} C:\";"#,
        r#"var text = @$"{items[0]} ""[none]""";"#,
        r#"var text = $"{format($"{items[0]} [none]")}";"#,
        r#"var text = $$"""[none] {literal} {{items[0]}}""";"#,
    ];
    for code in cases {
        let mut tokens = vec![];
        Syntax::CSharp.scan(code, |at, c| tokens.push((at as usize, c)));
        let at = |part: &str| code[..code.find(part).unwrap()].chars().count();
        assert!(
            !tokens.contains(&(at("[none]"), b'[')),
            "{code}: {tokens:?}"
        );
        for literal in ["{literal}", "{{hidden}}"] {
            if code.contains(literal) {
                assert!(!tokens.contains(&(at(literal), b'{')), "{code}");
            }
        }
        let pos = at("[0]");
        assert_eq!(
            Index::build(code, Syntax::CSharp).pair(pos),
            Some([pos, pos + 2]),
            "{code}"
        );
    }
}

#[test]
fn expanding_shell_documents_keep_commands_and_parameters_but_not_ordinary_quotes() {
    for (marker, terminator, expands) in [
        ("EOF", "EOF", true),
        ("-EOF", "\tEOF", true),
        ("'EOF'", "EOF", false),
        ("\"EOF\"", "EOF", false),
        (r"\EOF", "EOF", false),
        ("E'OF'", "EOF", false),
    ] {
        let code = format!(
            "cat <<{marker}\nit's literal ) 한글 \"$(date)\" ${{value}} $((1+(2))) \\$(escaped)\n{terminator}\necho $(after)\n"
        );
        let at = |s: &str| code[..code.find(s).unwrap()].chars().count();
        let mut tokens = vec![];
        Syntax::Shell.scan(&code, |i, c| tokens.push((i as usize, c)));
        for token in ["(date)", "{value}", "(2)"] {
            assert_eq!(
                tokens.contains(&(at(token), token.as_bytes()[0])),
                expands,
                "{code}: {tokens:?}"
            );
        }
        assert!(!tokens.contains(&(at("(escaped)"), b'(')));
        let pos = at("(after)");
        assert_eq!(
            Index::build(&code, Syntax::Shell).pair(pos),
            Some([pos, pos + 6])
        );
    }
}

#[test]
fn a_quoted_and_expanding_heredoc_on_one_command_can_have_different_delimiters() {
    let text =
        "cat <<'ONE' <<-TWO\n$(hidden)\nONE\n\t$(printf \"%s\" \"${x}\")\n\tTWO\nafter (pair)";
    let mut opens = vec![];
    Syntax::Shell.scan(text, |i, c| {
        if c == b'(' || c == b'{' {
            opens.push(i as usize)
        }
    });
    assert_eq!(
        opens,
        ["(printf", "{x}", "(pair)"].map(|s| text.find(s).unwrap())
    );
}

#[test]
fn swift_interpolation_keeps_a_nested_call_in_the_index() {
    let text = r#"let value = "skip [none] \(format(items[0]))""#;
    let at = text.find("[0]").unwrap();
    assert_eq!(
        Index::build(text, Syntax::Swift).pair(at),
        Some([at, at + 2])
    );
    assert_eq!(
        Index::build(text, Syntax::Swift).pair(text.find("[none]").unwrap()),
        None
    );
}

#[test]
fn javascript_regex_after_operators_does_not_end_the_surrounding_block() {
    for context in [
        "1 +",
        "2 -",
        "3 *",
        "value **",
        "value /",
        "x %",
        "x &",
        "x |",
        "x ^",
        "n > ",
        "n <",
        "n !==",
        "!",
        "x &&",
        "x ??",
        "x =>",
        "return /* a note */",
        "typeof",
        "void",
        "if (ok)",
        "while (run())",
    ] {
        let code = format!("function f() {{ {context} /[}}]/.test('}}'); done(); }}");
        let index = Index::build(&code, Syntax::JavaScript);
        let at = code.find('{').unwrap();
        assert_eq!(index.pair(at), Some([at, code.len() - 1]), "{code}");
        let start = code.find("/[}]/").unwrap();
        let mut within = false;
        Syntax::JavaScript.scan(&code, |pos, _| {
            within |= (start..start + 5).contains(&(pos as usize))
        });
        assert!(!within, "{code}");
    }
    for operand in [
        "i++",
        "j--",
        "(a || b)",
        "o.case",
        "o?.return",
        "obj . /* note */ throw",
        "user_await",
        "call<T>",
        "value!",
        "n /*+*/",
        r#""+" "#,
    ] {
        let code = format!("{operand} / (a + b) / divisor");
        let index = Index::build(&code, Syntax::JavaScript);
        let pos = code.find("(a +").unwrap();
        assert_eq!(index.pair(pos), Some([pos, pos + 6]), "{code}");
    }
}

#[test]
fn a_statement_block_permits_a_regex_but_a_value_still_allows_division() {
    for head in [
        "if (ok) {}",
        "if (ok) {} else {}",
        "while (again()) {}",
        "for (;;) { break; }",
        "try {} catch (e) {} finally {}",
        "switch (v) { default: break; }",
        "function g() { return {}; }",
        "class Example { run() {} }",
        "{}",
        "{ let value = {}; } /* comment */",
    ] {
        let source = format!("function f() {{ {head} /[}}]/.test(value); done(); }}");
        let pos = source.find('{').unwrap();
        assert_eq!(
            Index::build(&source, Syntax::JavaScript).pair(pos),
            Some([pos, source.len() - 1]),
            "{source}"
        );
    }
    for value in [
        "const a = {}",
        "const a = { x: {y: 2} }",
        "return { x: 1 }",
        "let f = function () { return {}; }",
        "const f = function named(x={}) {}",
        "const C = class C { f() {} }",
        "let pair = () => ({one:1})",
        "const c = `a${b}`",
        "value++",
        "call<T>",
        "(a + b)",
    ] {
        let code = format!("{value} / (left + right) / d");
        let start = code.find("(left").unwrap();
        assert_eq!(
            Index::build(&code, Syntax::JavaScript).pair(start),
            Some([start, start + 13]),
            "{code}"
        );
    }
}

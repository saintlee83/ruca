use super::*;

#[track_caller]
fn check(text: &str, html: &str, kept: &str) {
    let new = with_links(text, html);
    assert_eq!(new.as_deref().unwrap_or(text), kept, "{html}");
}

#[test]
fn a_link_stays_on_its_own_words_when_they_come_more_than_once() {
    check(
        "문서 또는 문서를",
        r#"<A
        HREF="https://a.test/1">문서</a> 또는 <a href="https://a.test/2">문서</a>를"#,
        "[문서](https://a.test/1) 또는 [문서](https://a.test/2)를",
    );
    let new = r#"<a href="https://a.test/new">docs</a>"#;
    let linked = "[docs](https://a.test/new)";
    check(
        "Read docs then docs",
        &format!("<html><head><title>docs</title></head><p>Read docs then {new}"),
        &format!("Read docs then {linked}"),
    );
    check(
        "1. Read docs\n2. docs",
        &format!("<ol><li>Read docs</li><li>{new}</li></ol>"),
        &format!("1. Read docs\n2. {linked}"),
    );
    check(
        "Read docs\n\nThen docs",
        &format!("<p>Re<b>ad</b> docs</p><p style='Display: none'>No</p><p>Then {new}</p>"),
        &format!("Read docs\n\nThen {linked}"),
    );
    // What the page has more than the words only matters before the last link.
    let more = "<button>Copy</button>";
    let html = format!("Read docs then {new}{more}");
    check(
        "Read docs then docs",
        &html,
        &format!("Read docs then {linked}"),
    );
    let html = format!("{more}Read docs then {new}");
    check(
        "Read docs then docs",
        &html,
        &format!("Read {linked} then docs"),
    );
    // Not inside of a longer word.
    let html = format!("{more}mydocs, docs2 or {new}");
    check(
        "mydocs, docs2 or docs",
        &html,
        &format!("mydocs, docs2 or {linked}"),
    );
}

#[test]
fn only_words_get_an_address_and_only_one_a_browser_or_a_mail_program_opens() {
    for href in [
        "javascript:alert(1)",
        "file:///etc/hosts",
        "/docs",
        "#top",
        "",
        "data:text/html,x",
        "ftp://a.test/",
    ] {
        check("docs", &format!(r#"<a href="{href}">docs</a>"#), "docs");
    }
    // An address that is shown stays as it is.
    let shown = "https://a.test/";
    check(shown, &format!(r#"<a href="{shown}">{shown}</a>"#), shown);
    check(
        "https://a.test",
        r#"<a href="https://a.test/">https://a.test</a>"#,
        "https://a.test",
    );
    check(
        "me@a.test",
        r#"<a href="mailto:me@a.test">me@a.test</a>"#,
        "me@a.test",
    );
    check(
        "Me",
        r#"<a href="mailto:me@a.test">Me</a>"#,
        "[Me](mailto:me@a.test)",
    );
    // Markdown that was copied with its address, code, and what is not shown.
    let markdown = "[docs](https://a.test/)";
    check(
        markdown,
        r#"[<a href="https://a.test/">docs</a>](https://a.test/)"#,
        markdown,
    );
    check(
        "let x: String",
        r#"<pre>let x: <a href="https://a.test">String</a></pre>"#,
        "let x: String",
    );
    check(
        "docs",
        r#"<script><a href="https://a.test">docs</a></script>docs"#,
        "docs",
    );
    check(
        "docs",
        r#"<!-- <a href="https://a.test">docs</a> -->docs"#,
        "docs",
    );
    // Its picture alone has no words.
    check(
        "docs",
        r#"<a href="https://a.test"><img src="a.png"></a>docs"#,
        "docs",
    );
}

#[test]
fn an_address_is_written_so_that_the_link_ends_where_it_should() {
    check(
        "a [b] c",
        r#"<a href=" https://a.test/x (1)?q=&quot;&amp;r ">a [b] c</a>"#,
        r#"[a \[b\] c](https://a.test/x%20%281%29?q="&r)"#,
    );
    // Hidden characters do not come in with an address.
    check(
        "docs",
        "<a href=\"https://a.test/a\u{200b}\u{e0041}\u{202e}b\">docs</a>",
        "[docs](https://a.test/ab)",
    );
}

#[test]
fn a_huge_page_brings_its_words_alone_and_soon() {
    let link = |n: usize| format!(r#"<a href="https://a.test/{n}">a</a> "#);
    let page = |count: usize| (0..count).map(link).collect::<String>();
    let words = "a ".repeat(MOST_LINKS + 1);
    assert!(with_links(&words, &page(MOST_LINKS)).is_some());
    assert!(with_links(&words, &page(MOST_LINKS + 1)).is_none());
    // Each label is only found inside of words, which ends the search.
    let long = "ba ".repeat(MOST_SEARCHED / 8);
    let began = std::time::Instant::now();
    assert!(with_links(&long, &page(MOST_LINKS)).is_none());
    let open = "<a href=x ".repeat(100_000);
    assert!(with_links("a", &open).is_none());
    assert!(began.elapsed() < std::time::Duration::from_secs(30));
}

#[test]
fn an_address_over_words_makes_a_link_of_them() {
    let over = |words: &str, pasted: &str| over_words(words, pasted);
    let link = Some("[the docs](https://a.test/)".to_owned());
    assert_eq!(over("the docs", " https://a.test/\n"), link);
    assert_eq!(
        over("me", "mailto:me@a.test").unwrap(),
        "[me](mailto:me@a.test)"
    );
    for (words, pasted) in [
        ("", "https://a.test"),
        ("  ", "https://a.test"),
        ("two\nlines", "https://a.test"),
        ("https://b.test", "https://a.test"),
        ("docs", "https://a.test and more"),
        ("docs", "a.test"),
        ("docs", "file:///etc/hosts"),
        ("docs", "C:\\Users"),
        ("docs", "note: this"),
    ] {
        assert_eq!(over(words, pasted), None, "{words:?} {pasted:?}");
    }
    for (words, says) in [
        ("<https://old.test>", "<https://old.test>"),
        ("a ` b", "a ` b"),
        ("`a` and `b", "`a` and `b"),
        ("a <b title=\"", "a <b title=\""),
        ("`Vec<T>[0]`", "Vec<T>[0]"),
        ("`", "`"),
        ("``", "``"),
    ] {
        let new = over(words, "https://a.test/").unwrap();
        let links = read(&format!("{new} ` and \"> more"));
        let [(true, to, said)] = &links[..] else {
            panic!("{new} is {links:?}");
        };
        assert_eq!(to, "https://a.test/", "{new}");
        assert!(said.starts_with(says), "{new} says {said}");
    }
}

/// The links and pictures of a Markdown text: where each leads and what it says.
fn read(markdown: &str) -> Vec<(bool, String, String)> {
    use pulldown_cmark::{Event, Parser, Tag};
    let mut all = vec![];
    for event in Parser::new(markdown) {
        match event {
            Event::Start(Tag::Link { dest_url, .. }) => {
                all.push((true, dest_url.to_string(), String::new()));
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                all.push((false, dest_url.to_string(), String::new()));
            }
            Event::Text(said) | Event::Code(said) | Event::InlineHtml(said) => {
                if let Some((.., label)) = all.last_mut() {
                    label.push_str(&said);
                }
            }
            _ => {}
        }
    }
    all
}

#[test]
fn a_link_leads_where_the_page_did_and_says_its_words_whatever_they_hold() {
    let shown = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;");
    for (before, label, href, leads) in [
        // Behind an exclamation mark it would be a picture, which Ruca could fetch.
        ("Look!", "here", "https://a.test/a.png", None),
        ("C:\\", "docs", "https://a.test/", None),
        // Code and an address in brackets would go on behind the label.
        ("", "a ` b", "https://a.test/", None),
        ("", "<https://bank.test>", "https://a.test/", None),
        ("", "a <b title=\"", "https://a.test/", None),
        // Markdown would take the backslash away, and then the host is another.
        (
            "",
            "docs",
            "https://a.test\\@b.test/",
            Some("https://a.test/@b.test/"),
        ),
        (
            "",
            "docs",
            "https:\\\\a.test/?q=\\d",
            Some("https://a.test/?q=%5Cd"),
        ),
        // The same with a character that is written by its number or name.
        (
            "",
            "docs",
            "https://a.test&#64;b.test/",
            Some("https://a.test&#64%3Bb.test/"),
        ),
        (
            "",
            "docs",
            "https://a.test/?a=1&copy;b=2;c",
            Some("https://a.test/?a=1&copy%3Bb=2;c"),
        ),
        // As a browser reads an address that is broken into lines.
        (
            "",
            "docs",
            "https://a.te\nst/a\tb",
            Some("https://a.test/ab"),
        ),
    ] {
        let text = format!("{before}{label} ` and \"> more");
        let html = format!(
            "{}<a href=\"{}\">{}</a> ` and \"&gt; more",
            shown(before),
            shown(href).replace('"', "&quot;"),
            shown(label)
        );
        let new = with_links(&text, &html).expect(label);
        let (link, to, said) = read(&new).remove(0);
        assert!(link && to == leads.unwrap_or(href), "{new} leads to {to}");
        assert!(said.starts_with(label), "{new} says {said}");
    }
}

#[test]
fn words_that_are_markdown_already_get_no_link_inside_of_their_own() {
    // As apps for notes copy: Markdown as the text, and the page it makes.
    for (text, html) in [
        (
            "See [`docs`](https://a.test/) now",
            r#"See <a href="https://a.test/"><code>docs</code></a> now"#,
        ),
        (
            "See [**docs**](https://a.test/) now",
            r#"See <a href="https://a.test/"><b>docs</b></a> now"#,
        ),
    ] {
        check(text, html, text);
    }
    assert_eq!(over_words("[a](https://a.test/)", "https://b.test/"), None);
}

#[test]
fn a_tag_that_would_hold_the_window_brings_the_words_alone() {
    // The tokenizer compares each attribute with all before it: this takes it many seconds.
    let many: String = (0..150_000).map(|n| format!("{n:x} ")).collect();
    let html = format!(r#"<a {many}href="https://a.test/">docs</a>"#);
    assert!(html.len() < 1 << 20);
    assert!(with_links("docs", &html).is_none());
    // What a page is made of otherwise is read as a whole.
    let html = format!(
        r#"<img src="data:image/png;base64,{}"><a href="https://a.test/">docs</a>"#,
        "QUJD".repeat(20_000)
    );
    assert!(with_links("docs", &html).is_some());
}

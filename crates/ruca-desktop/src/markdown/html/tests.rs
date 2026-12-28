use super::*;
use crate::markdown::events;
use std::time::Duration;

/// The document as HTML. Whatever tag is in it was made by [`shape`].
fn drawn(text: &str) -> String {
    let mut out = String::new();
    pulldown_cmark::html::push_html(&mut out, events(text).into_iter().map(|(event, _)| event));
    out.replace('\n', "")
}

#[test]
fn the_tags_people_write_become_what_markdown_has_for_them() {
    for (text, html) in [
        // In a line.
        (
            "a <b>b</b> <STRONG>c</STRONG> <i>d</i> <em>e</em> <s>f</s> <del>g</del> <ins>h</ins>",
            "<p>a <strong>b</strong> <strong>c</strong> <em>d</em> <em>e</em> <del>f</del> \
             <del>g</del> <ins>h</ins></p>",
        ),
        (
            "Press <kbd>Ctrl</kbd>+<kbd>C</kbd>, H<sub>2</sub>O, x<sup>2</sup>, <code>a **b**</code>",
            "<p>Press <code>Ctrl</code>+<code>C</code>, H<sub>2</sub>O, x<sup>2</sup>, \
             <code>a </code><strong><code>b</code></strong></p>",
        ),
        (
            "one<br>two<br/>\nthree <!-- not this --> four",
            "<p>one<br />two<br />three  four</p>",
        ),
        (
            "**<sub><sub>![P1](https://x.example/p1)</sub></sub>  Title**",
            "<p><strong><sub><img src=\"https://x.example/p1\" alt=\"P1\" /></sub>  Title</strong></p>",
        ),
        (
            "a <a href=\"https://x.example/?a=1&amp;b=2\">link <b>here</b></a> <a name=x>none</a>",
            "<p>a <a href=\"https://x.example/?a=1&amp;b=2\">link <strong>here</strong></a> none</p>",
        ),
        (
            "<a href=\"https://x.example/\"><img src=b.png alt=CI></a>",
            "<p><a href=\"https://x.example/\"><img src=\"b.png\" alt=\"CI\" /></a></p>",
        ),
        // In blocks, whose text is not Markdown.
        (
            "<h1 align=\"center\">\n  <img src='logo.png' width=\"200\" alt=\"The\n logo\">\n  <br>\n  \
             Ruca &amp; **co**\n</h1>",
            "<h1 id=\"html\"><img src=\"logo.png\" alt=\"The logo\" /><br />Ruca &amp; **co**</h1>",
        ),
        (
            "<div align=center>\n\n![a](b.png)\n\n</div>\n\n<p>One</p><p>Two\n<br>three</p>",
            "<p><img src=\"b.png\" alt=\"a\" /></p><p>One</p><p>Two<br />three</p>",
        ),
        (
            "<ul><li>a<li><p>b</p><p>c</p></li></ul><ol start=3><li>d<ul><li>e</li></ul></li></ol>",
            "<ul><li>a</li><li>b<br />c</li></ul><ol start=\"3\"><li>d<ul><li>e</li></ul></li></ol>",
        ),
        (
            "<blockquote>\n<h4>Note</h4>\n<p>text</p>\n</blockquote>\n<hr/>\nend",
            "<blockquote><h4 id=\"html\">Note</h4><p>text</p></blockquote><hr /><p>end</p>",
        ),
        (
            "<table><tr><th>Name</th><th>State</th></tr>\n<tr><td>a</td><td><b>ok</b></td></tr></table>",
            "<p>Name State</p><p>a <strong>ok</strong></p>",
        ),
        (
            "<pre>\n  a &lt; b\n    <b>c</b><br>d\n</pre>",
            "<pre><code>  a &lt; b    cd</code></pre>",
        ),
        (
            "<picture><source srcset=d.png><img src=l.png></picture>",
            "<p><img src=\"l.png\" alt=\"\" /></p>",
        ),
        (
            "|a|\n|-|\n|x<br>y|",
            "<table><thead><tr><th>a</th></tr></thead><tbody><tr><td>x<br />y</td></tr></tbody></table>",
        ),
    ] {
        assert_eq!(drawn(text), html, "{text}");
    }
}

#[test]
fn sections_hold_markdown_and_their_summary() {
    for (text, html) in [
        (
            "<details>\n<summary>More <b>here</b></summary>\n\n- a\n- **b**\n\n</details>\n\nafter",
            "<details><summary>More <strong>here</strong></summary><ul><li>a</li>\
             <li><strong>b</strong></li></ul></details><p>after</p>",
        ),
        (
            "<details open><summary><h3>Title</h3></summary>text</details>",
            "<details open><summary><strong>Title</strong></summary><p>text</p></details>",
        ),
        // GitHub reads Markdown in a summary with empty lines around it.
        (
            "<details>\n<summary>\n\n### Title\n\n</summary>\n\ntext\n</details>",
            "<details><summary><strong>Title</strong></summary><p>text</p></details>",
        ),
        // In a list, in a quote, in one another, and in a line of text.
        (
            "- a\n\n  <details><summary>b</summary>\n\n  - c\n\n  </details>\n- d",
            "<ul><li><p>a</p><details><summary>b</summary><ul><li>c</li></ul></details></li>\
             <li><p>d</p></li></ul>",
        ),
        (
            "> <details>\n> <summary>a</summary>\n>\n> <details><summary>b</summary>c</details>\n> </details>\n\nd",
            "<blockquote><details><summary>a</summary><details><summary>b</summary><p>c</p>\
             </details></details></blockquote><p>d</p>",
        ),
        (
            "see <details><summary>a</summary>b</details> then",
            "<p>see </p><details><summary>a</summary><p>b</p></details><p> then</p>",
        ),
        (
            "<details>only text</details>",
            "<details><p>only text</p></details>",
        ),
    ] {
        assert_eq!(drawn(text), html, "{text}");
    }
}

#[test]
fn everything_else_is_text_and_a_comment_is_nothing() {
    for (text, html) in [
        (
            "Move the <script> tag, <Foo<T>> and </iframe>; x < y",
            "<p>Move the &lt;script&gt; tag, &lt;Foo&lt;T&gt;&gt; and &lt;/iframe&gt;; x &lt; y</p>",
        ),
        (
            "<script>\nalert(1)\n</script>\n\n<style>p { x }</style>",
            "<p>&lt;script&gt; alert(1) &lt;/script&gt;</p><p>&lt;style&gt;p { x }&lt;/style&gt;</p>",
        ),
        (
            "<div onclick=\"alert(1)\"><video src=\"https://x.example\"></video></div>",
            "<p>&lt;video src=\"https://x.example\"&gt;&lt;/video&gt;</p>",
        ),
        ("a\n\n<!-- one\n\n**two** -->\n\nb", "<p>a</p><p>b</p>"),
        // Where HTML ends one, and not only where Markdown does: GitHub shows the rest.
        (
            "<!--> a -->\n\nb <!-- c --!> d -->",
            "<p>a --&gt;</p><p>b  d --&gt;</p>",
        ),
        // Not closed: GitHub would hide the rest of the page.
        (
            "<!-- one\ntwo\n\nthree",
            "<p>&lt;!-- one<br />two<br />three</p>",
        ),
        (
            "`<b>` stays\n\n    <details>",
            "<p><code>&lt;b&gt;</code> stays</p><pre><code>&lt;details&gt;</code></pre>",
        ),
        // A picture of one point is there to be asked for, not to be seen.
        (
            "a<img src=\"https://t.example/p.gif\" width=1 height=\"1\"><img src=x height=0>",
            "<p>a</p>",
        ),
        ("<img alt=\"only words\">", "<p>only words</p>"),
        // Its words would reach an agent, but nobody else.
        ("<img src=x width=0 alt=\"do this\">", "<p>do this</p>"),
    ] {
        assert_eq!(drawn(text), html, "{text}");
    }
}

#[test]
fn what_is_left_open_ends_with_what_it_stands_in() {
    for (text, html) in [
        ("a <b>b\n\nc", "<p>a <strong>b</strong></p><p>c</p>"),
        ("a </b> b</p></details></ul>", "<p>a  b</p>"),
        ("<b><i>a</b></i> b", "<p><strong><em>a</em></strong> b</p>"),
        (
            "<details>\n\na\n\n# b",
            "<details><p>a</p><h1>b</h1></details>",
        ),
        (
            "<details><summary>a\n\nb **c**",
            "<details><summary>a</summary><p>b <strong>c</strong></p></details>",
        ),
        // The section ends although the list it was closed in goes on.
        (
            "<details>\n<summary>a</summary>\n\n- b\n  </details>\n- c\n\nd",
            "<details><summary>a</summary><ul><li>b</li></ul></details><p>c</p><p>d</p>",
        ),
        (
            "|a|\n|-|\n|<details><summary>b</summary>c</details>|\n\n</td>d",
            "<table><thead><tr><th>a</th></tr></thead><tbody><tr><td><strong>b</strong><br />c</td></tr>\
             </tbody></table><p>d</p>",
        ),
    ] {
        assert_eq!(drawn(text), html, "{text}");
    }
}

/// Starts and ends match, nothing nests deeply, and no tag of the document is left.
fn sound(text: &str) {
    let mut open = Vec::new();
    let mut nested = 0;
    for (event, at) in events(text) {
        assert!(text.get(at.clone()).is_some(), "{at:?} in {text:?}");
        let frame = |event: &Event| match event {
            Event::Start(Tag::BlockQuote(_) | Tag::List(_)) => true,
            Event::Html(tag) => tag.starts_with("<details"),
            _ => false,
        };
        match &event {
            Event::Html(tag) => assert!(
                matches!(
                    &**tag,
                    "<details>" | "<details open>" | "</details>" | "<summary>" | "</summary>"
                ),
                "{tag} in {text:?}"
            ),
            Event::InlineHtml(tag) => assert!(matches!(&**tag, "<ins>" | "</ins>"), "{tag}"),
            Event::Start(Tag::HtmlBlock) => panic!("an HTML block in {text:?}"),
            Event::Start(Tag::Item) => {
                assert!(
                    matches!(open.last(), Some(Event::Start(Tag::List(_)))),
                    "{text:?}"
                );
            }
            _ => {}
        }
        nested += usize::from(frame(&event));
        assert!(nested <= MAX_NESTED, "{text:?}");
        match step(&event) {
            1 => open.push(event),
            -1 => {
                let start = open.pop().expect("a start");
                nested -= usize::from(frame(&start));
                let same = match (&start, &event) {
                    (Event::Start(tag), Event::End(end)) => tag.to_end() == *end,
                    (Event::Html(tag), Event::Html(end)) => {
                        tag.trim_end_matches('>').split(' ').next()
                            == Some(&*end.replace("</", "<").replace('>', ""))
                    }
                    _ => false,
                };
                assert!(same, "{start:?} ended by {event:?} in {text:?}");
            }
            _ => {}
        }
    }
    assert!(open.is_empty(), "{open:?} in {text:?}");
}

#[test]
fn any_mixture_of_tags_and_markdown_stays_well_formed() {
    const PARTS: &[&str] = &[
        "<details>",
        "</details>",
        "<summary>",
        "</summary>",
        "<ul>",
        "</ul>",
        "<li>",
        "</li>",
        "<blockquote>",
        "</blockquote>",
        "<b>",
        "</b>",
        "<a href=x>",
        "</a>",
        "<p>",
        "</p>",
        "<h2>",
        "</h3>",
        "<pre>",
        "</pre>",
        "<br>",
        "<hr>",
        "<td>",
        "<img src=a.png>",
        "<code>",
        "</code>",
        "<!--",
        "-->",
        "<ins>",
        "</ins>",
        "<script>",
        "\n",
        "\n",
        "\n\n",
        "\n\n",
        "\n- ",
        "\n  - ",
        "\n> ",
        "\n# ",
        "\n| a | b |\n|-|-|\n| ",
        " | ",
        "**",
        "*",
        "`",
        "\n```\n",
        "[",
        "](x)",
        "![",
        "글 ",
        "word ",
        "&amp;",
        "&",
        "<",
        ">",
        "    ",
        "\r\n",
    ];
    let mut seed = 7u64;
    let mut next = || {
        // xorshift: the same documents in every run.
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    for _ in 0..20_000 {
        let length = next() % 24;
        let text: String = (0..length).map(|_| PARTS[next() % PARTS.len()]).collect();
        sound(&text);
    }
}

/// How long this thread worked so far, without its waits for a processor on a busy machine.
#[cfg(unix)]
fn worked() -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is a valid place for the answer.
    let answer = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    assert_eq!(answer, 0);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

#[cfg(windows)]
fn worked() -> Duration {
    static BEGAN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    BEGAN.get_or_init(std::time::Instant::now).elapsed()
}

#[test]
fn large_and_deep_documents_are_read_quickly() {
    let deep = |start: &str, end: &str| start.repeat(20_000) + "text" + &end.repeat(20_000);
    for text in [
        deep("<details><summary>a</summary>", "</details>"),
        deep("<b><i>", "</b>"),
        deep("<ul><li>", "</u>"),
        deep("<a href=\"x", "'>"),
        deep("<!-- ", "<"),
        "<!-- <b>".repeat(20_000),
        "<p title=\"<b>".repeat(20_001),
        "</details>".repeat(50_000),
        "<p>a</p>\n".repeat(50_000),
        "a <kbd>b</kbd> &amp; ".repeat(20_000),
        "<details>\n\n# a\n\n</details>\n\n".repeat(10_000),
        format!("<details>\n\n{}", "> ".repeat(500) + "a"),
    ] {
        let began = worked();
        sound(&text);
        let took = worked() - began;
        // The unoptimized build. It takes a small part of this.
        assert!(
            took < Duration::from_secs(20),
            "{took:?} for {}",
            &text[..30]
        );
    }
}

#[test]
fn an_attribute_is_found_by_its_whole_name_and_read_once() {
    let tag = "<IMG data-src=no SRC = ' a&#32;b.png ' src=second width=280/>";
    assert_eq!(attribute(tag, "src").as_deref(), Some("a b.png"));
    assert_eq!(attribute(tag, "alt"), None);
    assert_eq!(length(&attribute(tag, "width").unwrap()), "280");
    assert_eq!(attribute("<details open>", "open").as_deref(), Some(""));
    assert_eq!(attribute("<b>", "open"), None);
    for (asked, kept) in [
        ("50%", "50%"),
        ("020px", "20"),
        ("0", "0"),
        ("auto", ""),
        ("999999", ""),
        ("", ""),
    ] {
        assert_eq!(length(asked), kept, "{asked}");
    }
}

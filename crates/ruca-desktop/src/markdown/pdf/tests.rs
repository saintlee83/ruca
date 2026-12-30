use super::*;

fn source(text: &str, front: bool) -> Source {
    Source {
        root: "/w".into(),
        path: "docs/a<b.md".into(),
        text: text.into(),
        front,
    }
}

#[test]
fn the_page_holds_its_pictures_and_keeps_html_as_text() {
    let text = "---\nowner: <me>\n---\n# Plan\n\n![a](img/a.png) ![b](https://x.example/b.png) ![c](../../c.png)\n\n<script>alert(1)</script>\n\n`![d](d.png)`\n\n|x|\n|-|\n|y|\n\n> [!TIP]\n> Read\n";
    let png = b"\x89PNG\r\n\x1a\n";
    let asked = std::cell::RefCell::new(vec![]);
    let page = source(text, true).html(|path| {
        asked.borrow_mut().push(path.to_owned());
        Some(png.to_vec())
    });
    // Only the document's own picture inside the workspace is read.
    assert_eq!(*asked.borrow(), [PathBuf::from("docs/img/a.png")]);
    assert!(page.contains(&format!(
        "<img decoding=\"sync\" src=\"data:image/png;base64,{}\"",
        BASE64_STANDARD.encode(png)
    )));
    assert!(page.contains("default-src 'none'; img-src data:;"));
    assert!(page.contains("<title>a&lt;b</title>"));
    assert!(page.contains("<pre>owner: &lt;me&gt;</pre>"));
    assert!(page.contains("&lt;script&gt;") && !page.contains("<script"));
    assert!(page.contains("<table>") && page.contains("markdown-alert-tip"));
    assert!(!source(text, false).html(|_| None).contains("owner"));
}

#[test]
fn the_html_of_the_document_prints_as_the_preview_shows_it_with_every_section_open() {
    let text = "<details onclick=\"alert(1)\"><summary>More</summary>\n\ninside <kbd>K</kbd>\n\n</details>\n\n\
        <img src=\"img/a.png\" width=20 onerror=\"alert(1)\"> <!-- hidden --> <iframe src=\"x\">\n";
    let page = source(text, true).html(|path| {
        assert_eq!(path, Path::new("docs/img/a.png"));
        Some(b"\x89PNG\r\n\x1a\n".to_vec())
    });
    assert!(
        page.contains("<details open><summary>More</summary>"),
        "{page}"
    );
    assert!(page.contains("inside <code>K</code>"), "{page}");
    assert!(
        page.contains("<img decoding=\"sync\" src=\"data:image/png;"),
        "{page}"
    );
    assert!(
        page.contains("&lt;iframe") && !page.contains("<iframe"),
        "{page}"
    );
    assert!(
        !page.contains("alert(") && !page.contains("hidden"),
        "{page}"
    );
}

#[test]
fn a_link_to_a_note_prints_only_what_is_shown_for_it() {
    let text = "See [[docs/Plan#Part|the <plan>]] and [[Plan]], not `[[code]]`.\n";
    let page = source(text, true).html(|_| None);
    let shown = "<p>See the &lt;plan&gt; and Plan, not <code>[[code]]</code>.</p>";
    assert!(page.contains(shown), "{page}");
}

#[test]
fn code_has_the_colors_of_its_language_and_stays_text() {
    let page = |text: &str| source(text, false).html(|_| None);
    let block = |text: &str| {
        let page = page(text);
        let from = page.find("<pre>").unwrap();
        page[from..page.find("</pre>").unwrap()].to_owned()
    };
    // The words of a block as they print, without the pieces they are in.
    let words = |html: &str| {
        let tags = regex::Regex::new("<[^>]*>").unwrap();
        tags.replace_all(html, "").into_owned()
    };
    for (language, code) in [
        ("rust", "// why\nfn main() { let a = 1; }\n"),
        ("rust,ignore", "fn main() {}\n"),
        ("Python", "def f(a):\n    return 'x'\n"),
        ("ts", "const a: string = 'x'\n"),
        ("json", "{\"a\": [1, null]}\n"),
        ("sh", "if true; then echo hi; fi\n"),
    ] {
        let html = block(&format!("```{language}\n{code}```\n"));
        let colors: std::collections::HashSet<_> = html
            .split("color:#")
            .skip(1)
            .map(|rest| &rest[..6])
            .collect();
        assert!(colors.len() > 1, "{language}: {html}");
        let mut plain = String::new();
        push_html(&mut plain, [Event::Text(code.into())].into_iter());
        assert_eq!(words(&html), plain, "{language}");
    }
    // Nothing to color by.
    for fence in [
        "```no-such-language\n<b>&\n```",
        "```\n<b>&\n```",
        "    <b>&",
    ] {
        let html = block(fence);
        assert!(!html.contains("<span"), "{html}");
        assert!(html.contains("&lt;b&gt;&amp;"), "{html}");
    }
    // Neither the code nor the name of its language can leave its place in the page.
    let hostile = "</span></code></pre><script>alert(1)</script><img src=x onerror=alert(1)>";
    for language in ["html", "js", "\"><script>alert(1)</script>", "none"] {
        let page = page(&format!("```{language}\n{hostile}\n// \"{hostile}\n```\n"));
        assert!(
            !page.contains("<script") && !page.contains("<img"),
            "{page}"
        );
        assert_eq!(page.matches("</pre>").count(), 1, "{page}");
        let open = page.matches("<span").count();
        assert_eq!(page.matches("</span>").count(), open);
        assert_eq!(open > 0, matches!(language, "html" | "js"), "{language}");
    }
}

#[test]
fn code_past_the_editor_s_limit_stays_plain() {
    let long = "let a = 1;\n".repeat(crate::workbench::HIGHLIGHT_LIMIT / 11 + 1);
    let page = source(
        &format!("```rs\n{long}```\n\n```rs\nlet b = 2;\n```\n"),
        false,
    );
    let page = page.html(|_| None);
    let (first, second) = page.split_once("</pre>").unwrap();
    assert!(!first.contains("<span") && first.contains("let a = 1;"));
    assert!(second.contains("<span"));
}

#[test]
fn only_links_to_pages_and_mail_stay_links() {
    let text = "[a](https://x.example/) [b](JavaScript:alert(1)) [c](file:///etc/hosts) [d](other.md) <me@x.example> [e](<java\tscript:alert(1)>)";
    let page = source(text, false).html(|_| None);
    let links: Vec<_> = page
        .split("href=\"")
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap())
        .collect();
    let mail = "mailto:me@x.example";
    assert_eq!(links, ["https://x.example/", "", "", "other.md", mail, ""]);
}

#[test]
fn diagrams_print_as_pixels_without_their_external_links() {
    let page = source(
        "```mermaid\nflowchart LR\nA --> B\nclick A \"https://example.invalid/\"\n```",
        false,
    )
    .html(|_| None);
    assert!(page.contains("Mermaid diagram") && page.contains("data:image/png;base64,"));
    assert!(!page.contains("example.invalid") && !page.contains("<svg"));
}

#[test]
fn the_pdf_picker_cannot_overwrite_a_markdown_source_or_an_alias() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let source = Source {
        root: temp.path().to_owned(),
        path: "input.md".into(),
        text: "Draft".into(),
        front: false,
    };
    let original = temp.path().join("input.md");
    std::fs::write(&original, "Original")?;
    let alias = temp.path().join("copy.pdf");
    std::fs::hard_link(&original, &alias)?;
    for invalid in [&original, &alias, &temp.path().join("draft.txt")] {
        assert!(source.check_target(invalid).is_err());
    }
    source.check_target(&temp.path().join("output.PDF"))?;
    assert_eq!(std::fs::read_to_string(original)?, "Original");
    Ok(())
}

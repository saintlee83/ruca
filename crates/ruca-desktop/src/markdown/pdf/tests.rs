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

use super::super::Source;
use super::*;
use std::fs;

fn page(text: &str) -> String {
    let source = Source {
        root: ".".into(),
        path: "page.md".into(),
        text: text.into(),
        front: true,
    };
    source.html(|_| None)
}

#[test]
fn a_real_pdf_with_more_than_one_page_is_written_and_failure_preserves_it() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let to = temp.path().join("notes.pdf");
    let text = format!(
        "---\nversion: 1\n---\n# A heading\n\n{}\n\n```rust\nfn main() {{}}\n```\n",
        "Text with **weight**, [a link](https://example.invalid), *emphasis*, and a `name`.\n\n"
            .repeat(85)
    );
    let target = || super::super::Target::capture(&to, &temp.path().join("notes.md"));
    write(&page(&text), target()?)?;
    let bytes = fs::read(&to)?;
    assert!(bytes.starts_with(b"%PDF-"));
    assert!(bytes.windows(5).any(|b| b == b"%%EOF"));
    // krilla compresses page dictionaries. Its XMP count comes from the
    // pages the serializer actually received.
    let body = String::from_utf8_lossy(&bytes);
    let pages = body
        .split_once("<xmpTPg:NPages>")
        .and_then(|(_, body)| body.split_once("</xmpTPg:NPages>"))
        .and_then(|(n, _)| n.parse::<usize>().ok());
    assert!(pages.is_some_and(|n| n >= 3), "{pages:?}");
    assert!(write("invalid", target()?).is_err());
    assert_eq!(fs::read(to)?, bytes);
    Ok(())
}

#[test]
fn the_export_includes_a_diagram_and_never_requests_a_remote_image() -> io::Result<()> {
    let html = page(
        "| Name | Qty |\n|---|---|\n| A | 2 |\n\n![local](https://example.invalid/never.png)\n\n```mermaid\nflowchart LR\nA --> B\n```",
    );
    let blocks = content::parse(&html)?;
    assert_eq!(
        blocks
            .iter()
            .filter(|b| matches!(b, Block::Cells(_, _)))
            .count(),
        2
    );
    let pdf = render(&html)?;
    assert!(pdf.windows(6).any(|v| v == b"/Image"));
    assert!(!pdf.windows(9).any(|v| v == b"never.png"));
    Ok(())
}

#[test]
fn a_local_svg_is_included_as_pixels_without_running_its_markup() -> io::Result<()> {
    let source = Source {
        root: ".".into(),
        path: "report.md".into(),
        text: "![chart](chart.svg)".into(),
        front: false,
    };
    let html=source.html(|_|Some(br#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="24" height="16" fill="blue"/></svg>"#.to_vec()));
    let bytes = render(&html)?;
    assert!(bytes.windows(6).any(|v| v == b"/Image"));
    assert!(!bytes.windows(4).any(|v| v == b"<svg"));
    Ok(())
}

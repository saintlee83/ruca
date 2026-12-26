use super::{
    super::tests::{Window, copied, window},
    Document,
};
use eframe::egui::{Event, OutputCommand, accesskit::Role};
use egui_kittest::kittest::{NodeT, Queryable};
use std::{
    io,
    time::{Duration, Instant},
};

const PAGE: &str = r#"<!DOCTYPE html>
<html><head><title>Not shown</title><style>body { color: red }</style>
<script>fetch("https://example.invalid/script")</script></head>
<body onload="alert(1)"><h1>월간 보고서</h1>
<p>Read <a href="https://example.invalid/link">the details</a> &amp; <b>answer</b>.</p>
<img src="https://example.invalid/logo.png" alt="Logo"><iframe src="file:///etc/hosts">needle</iframe>
<table><tr><th>Item</th><th>Price</th></tr><tr><td>Tea</td><td>3 €</td></tr></table>
</body></html>"#;

fn says(h: &Window, text: &str) -> bool {
    h.query_all_by_value(text).next().is_some()
}

/// Waits for the preview, and gives the longest that one frame took.
fn read(h: &mut Window, text: &str) -> Duration {
    let end = Instant::now() + Duration::from_secs(60);
    let mut longest = Duration::ZERO;
    while !says(h, text) {
        let start = Instant::now();
        assert!(start < end, "still waiting for the preview");
        h.step();
        longest = longest.max(start.elapsed());
        std::thread::sleep(Duration::from_millis(5));
    }
    longest
}

#[test]
fn a_page_is_shown_as_labels_and_nothing_in_it_can_be_opened() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let reply = format!("Here it is:\n\n```html\n{PAGE}\n```\n\n```html\n<p>A part</p>\n```\n");
    let (mut h, ..) = window(root.path(), &reply)?;
    // One switch: a part of a page has none.
    let switch = h.get_by_label("Preview");
    assert_eq!(switch.accesskit_node().role(), Role::RadioButton);
    assert_eq!(h.get_all_by_label("Wrap lines").count(), 2);
    assert!(!says(&h, "월간 보고서"));
    switch.click();
    read(&mut h, "월간 보고서");
    h.run_steps(2);
    for text in [
        "월간 보고서",
        "Read the details & answer.",
        "Item | Price",
        "Tea | 3 €",
    ] {
        assert!(says(&h, text), "{text}");
    }
    assert!(!says(&h, PAGE));
    // The name of the message has all its words. The page has not.
    assert_eq!(h.query_all_by_label_contains("needle").count(), 1);
    assert!(h.query_all_by_role(Role::Link).next().is_none());
    assert_eq!(h.get_all_by_label("Wrap lines").count(), 1);
    h.get_by_label("Read the details & answer.").click();
    h.run_steps(3);
    let commands = &h.output().platform_output.commands;
    let opens = |command: &OutputCommand| matches!(command, OutputCommand::OpenUrl(_));
    assert!(!commands.iter().any(opens), "{commands:?}");
    h.get_all_by_label("Copy code").next().unwrap().click();
    let end = if cfg!(windows) { "\r\n" } else { "\n" };
    copied(&mut h, &format!("{PAGE}\n").replace('\n', end));

    // Find marks what the code says, and the preview is back after it.
    h.get_by_label("Find in chat").click();
    h.run_steps(3);
    h.input_mut().events.push(Event::Text("needle".into()));
    let end = Instant::now() + Duration::from_secs(20);
    while h.query_by_label("1/1").is_none() || !says(&h, PAGE) {
        assert!(Instant::now() < end, "still waiting for the hit");
        std::thread::sleep(Duration::from_millis(10));
        h.run_steps(2);
    }
    h.get_by_label("Close find").click();
    h.run_steps(4);
    assert!(says(&h, "월간 보고서") && !says(&h, PAGE));
    h.get_by_label("Code").click();
    h.run_steps(4);
    assert!(says(&h, PAGE) && !says(&h, "월간 보고서"));
    Ok(())
}

#[test]
fn a_page_that_takes_long_to_read_does_not_hold_the_window() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    // Each is compared with all before it.
    let many: String = (0..12_000).map(|n| format!(" a{n}")).collect();
    let page = format!("<html><p{many}>Late</p></html>");
    let start = Instant::now();
    Document::parse(page.clone(), false);
    let alone = start.elapsed();
    let (mut h, ..) = window(root.path(), &format!("```html\n{page}\n```\n"))?;
    h.get_by_label("Preview").click();
    let longest = read(&mut h, "Late");
    assert!(longest < alone / 2, "{longest:?} of {alone:?}");
    Ok(())
}

#[test]
fn only_a_whole_page_is_a_page() {
    for page in ["<!doctype HTML>", "\n <html lang='ko'>", "<HTML>\n"] {
        assert!(super::is_page("HTML", page), "{page}");
    }
    for part in [
        "<p>Hi</p>",
        "<html",
        "<htmlx>",
        "<!doctype html5>",
        "",
        "표",
    ] {
        assert!(!super::is_page("html", part), "{part}");
    }
    assert!(!super::is_page("xml", "<html>"));
}

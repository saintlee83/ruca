use crate::chat::asks::tests::{Fixture, press, says, until, write};
use eframe::egui::{Event, OutputCommand};
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::{Value, json};
use std::io;

fn asked(more: Value) -> Value {
    let mut params = json!({"threadId":"t","turnId":"u","serverName":"docs","_meta":null});
    let more = more.as_object().unwrap().clone();
    params.as_object_mut().unwrap().extend(more);
    json!({"method":"mcpServer/elicitation/request","params":params})
}

#[test]
fn a_form_says_who_asks_and_sends_only_what_fits() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let item = f.codex(asked(
        json!({"mode":"form","message":"Ruca\u{202e} needs this","requestedSchema":{
        "type":"object","required":["a"],"properties":{
            "a":{"type":"string","title":"Na\u{200b}me","description":"Of the space","minLength":3},
            "b":{"type":"integer","default":3,"maximum":9},
            "c":{"type":"string","enum":["r","g"],"enumNames":["Red","Green"],"default":"r"},
            "d":{"type":"array","items":{"type":"string","enum":["p","q"]},"default":["p"]},
            "e":{"type":"boolean"}}}}),
    ));
    let mut h = f.window(root.path());
    until(&mut h, "the card", |h| {
        says(h, "The MCP server docs asks for your answer")
    });
    for text in [
        "The words below come from this server, not from the agent or Ruca.",
        "Do not enter passwords, keys or other secrets here.",
        "Ruca⟨U+202E⟩ needs this",
        "Na⟨U+200B⟩me (required)",
        "Of the space",
        "Needs at least 3 characters",
        "Needs a whole number, at most 9",
        "Waiting for your answer",
    ] {
        assert!(says(&h, text), "{text}");
    }
    write(&mut h, "Na⟨U+200B⟩me, required", "Al");
    press(&mut h, "Submit");
    until(&mut h, "the reason", |h| {
        says(h, "This has to be at least 3 characters")
            && says(h, "Not sent yet: 1 field needs a change")
    });
    assert_eq!(f.answer(&item), None);
    write(&mut h, "Na⟨U+200B⟩me, required", "ma");
    h.get_by_label("Green").scroll_to_me();
    press(&mut h, "Green");
    h.get_by_label("q").scroll_to_me();
    press(&mut h, "q");
    // A choice that is not required can be taken back.
    for _ in 0..2 {
        h.get_by_label("Yes").scroll_to_me();
        press(&mut h, "Yes");
    }
    press(&mut h, "Submit");
    until(&mut h, "the answer", |_| f.answer(&item).is_some());
    let filled =
        json!([{"typed":"Alma"},{"typed":"3"},{"picked":[1]},{"picked":[0,1]},{"picked":[]}]);
    assert_eq!(f.answer(&item).unwrap()["filled"], filled);
    until(&mut h, "the row", |h| {
        says(h, "You answered the form of the MCP server docs")
            && h.query_by_label("Submit").is_none()
    });

    // One that ends first leaves what was typed in it.
    let item = f.codex(asked(
        json!({"mode":"form","message":"More","requestedSchema":{
        "type":"object","properties":{"a":{"type":"string","title":"Name"},
            "b":{"type":"string","title":"Place","default":"Here"}}}}),
    ));
    until(&mut h, "the next form", |h| says(h, "Name (optional)"));
    write(&mut h, "Name, optional", "Al");
    let closed = "UPDATE chat_asks SET state='closed' WHERE item=?";
    f.db.execute(closed, [&item]).unwrap();
    until(&mut h, "the words", |h| says(h, "Name: Al"));
    assert!(!says(&h, "Place: Here"));
    Ok(())
}

#[test]
fn a_page_opens_only_with_the_button_and_only_from_the_window_that_was_first() -> io::Result<()> {
    const URL: &str = "https://a.example/sign-in?x=1";
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let page = |message: &str| {
        f.codex(asked(
            json!({"mode":"url","message":message,"url":URL,"elicitationId":"e"}),
        ))
    };
    let opened = |h: &super::super::tests::Window| {
        let commands = &h.output().platform_output.commands;
        commands
            .iter()
            .any(|command| matches!(command, OutputCommand::OpenUrl(open) if open.url == URL))
    };
    let first = page("First");
    let mut h = f.window(root.path());
    until(&mut h, "the card", |h| {
        says(h, "The MCP server docs asks you to open a page")
    });
    assert!(says(&h, "a.example") && says(&h, URL));
    assert!(!opened(&h));
    press(&mut h, "Decline");
    until(&mut h, "the answer", |h| {
        assert!(!opened(h));
        f.answer(&first).is_some()
    });
    assert_eq!(f.answer(&first), Some(json!({"deny":null})));

    let second = page("Second");
    until(&mut h, "the next page", |h| says(h, "Second"));
    // Another window answers as this one still shows the card.
    h.run_steps(4);
    until(&mut h, "the button", |h| {
        !h.get_by_label("Open page").accesskit_node().is_disabled()
    });
    f.db.execute(
        "UPDATE chat_asks SET state='closed' WHERE item=?",
        [&second],
    )
    .unwrap();
    h.get_by_label("Open page").click();
    until(&mut h, "the row", |h| {
        assert!(!opened(h));
        h.query_by_label("Open page").is_none()
    });

    let third = page("Third");
    until(&mut h, "the last page", |h| says(h, "Third"));
    h.run_steps(4);
    until(&mut h, "the button", |h| {
        !h.get_by_label("Open page").accesskit_node().is_disabled()
    });
    h.get_by_label("Open page").click();
    until(&mut h, "the browser", opened);
    assert_eq!(f.answer(&third), Some(json!("once")));
    h.input_mut().events.push(Event::PointerGone);
    h.step();
    assert!(!opened(&h));
    Ok(())
}

#[test]
fn a_page_that_is_done_meanwhile_is_not_opened() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let f = Fixture::new(root.path())?;
    let mut request = json!({"subtype":"elicitation","mcp_server_name":"docs","message":"Sign in",
        "mode":"url","url":"https://a.example/x","elicitation_id":"e"});
    let item = f.codex(request.clone());
    let mut h = f.window(root.path());
    until(&mut h, "the card", |h| {
        says(h, "The MCP server docs asks you to open a page")
            && h.query_by_label("Open page").is_some()
    });
    request["completed"] = true.into();
    let sql = "UPDATE chat_asks SET request=? WHERE item=?";
    f.db.execute(sql, [&request.to_string(), &item]).unwrap();
    until(&mut h, "the notice", |h| {
        says(
            h,
            "The server says that this page is already done. You need not open it.",
        ) && h.query_by_label("Open page").is_none()
    });
    press(&mut h, "Continue");
    until(&mut h, "the answer", |h| {
        let commands = &h.output().platform_output.commands;
        assert!(
            !commands
                .iter()
                .any(|command| matches!(command, OutputCommand::OpenUrl(_)))
        );
        f.answer(&item).is_some()
    });
    assert_eq!(f.answer(&item), Some(json!("once")));
    Ok(())
}

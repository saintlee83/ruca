//! A chat's tab marks its status as a terminal's tab does.
use super::*;
use crate::egui::{Rect, accesskit::Role};
use egui_kittest::kittest::NodeT;

fn accept(h: &mut Harness<'_, Desktop>, path: &Path, chats: &[(Uuid, &str)], turn: u64) {
    let rows = chats.iter().map(|(id, state)| {
        let snapshot = Snapshot {
            terminal: None,
            cwd: path.to_owned(),
            provider: "claude",
            turn: Some(turn),
            state: state.replace("asking", "running"),
            asking: *state == "asking",
            created_ms: None,
            finished_ms: None,
        };
        (*id, path.to_owned(), snapshot)
    });
    let feed = &mut h.state_mut().inbox.native;
    feed.accept(rows.collect(), None);
    // Only these rows: the store has no such chats.
    feed.job = None;
    feed.last = Some(Instant::now());
    h.run_steps(2);
}

/// What a tab says of its state, and where it stands.
fn tab(h: &Harness<'_, Desktop>, title: &str) -> (Option<String>, Rect) {
    let node = h
        .get_all_by_label(title)
        .find(|node| {
            node.accesskit_node().role() != Role::Label
                && node.rect().top() < crate::theme::PILL_HEIGHT
        })
        .unwrap_or_else(|| panic!("no tab {title}"));
    (node.accesskit_node().description(), node.rect())
}

#[test]
fn chat_tabs_in_both_groups_say_their_status_at_one_width() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let app = h.state_mut();
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    let path = app.workspace.clone().unwrap();
    let [first, second, shared] = std::array::from_fn(|_| Uuid::new_v4());
    let mut tabs = Tabs::new(
        vec![
            Tab::Browser,
            Tab::Conversation(first, "Compile the parser".into()),
            Tab::Changes,
            Tab::Conversation(second, "Write the release notes".into()),
            Tab::Chat,
        ],
        0,
    );
    // Beside the first group, neither chat is its group's selected tab.
    tabs.move_to_group(3, true, false, false);
    tabs.move_to_group(2, true, false, false);
    tabs.focus(0);
    app.benches.insert(path.clone(), tabs);
    app.chat_panes.insert(path.clone(), Chat::of(shared));
    h.run_steps(3);
    // The first poll of these chats, which the store does not have, is out of the way.
    refresh(&mut h);
    let titles = ["Compile the parser", "Write the release notes", "Chat"];
    let idle = titles.map(|title| tab(&h, title));
    assert!(idle.iter().all(|(state, _)| state.is_none()));
    let ids = [first, second, shared];
    for (turn, state, said) in [
        (1, "running", Some("Working")),
        (1, "completed", Some("Done")),
        (2, "queued", Some("Working")),
        (2, "asking", Some("Needs attention")),
        (2, "running", Some("Working")),
        (2, "failed", Some("Needs attention")),
    ] {
        accept(&mut h, &path, &ids.map(|id| (id, state)), turn);
        for (title, (_, rect)) in titles.iter().zip(&idle) {
            let (state, now) = tab(&h, title);
            assert_eq!(state.as_deref(), said, "{title}");
            assert_eq!(now, *rect, "{title}");
        }
    }
    // Read, it is idle again; the others still wait.
    h.state_mut().mark_items(&[ThreadKey::Chat(first)], true);
    h.run_steps(2);
    assert_eq!(tab(&h, titles[0]).0, None);
    assert_eq!(tab(&h, titles[1]).0.as_deref(), Some("Needs attention"));
    Ok(())
}

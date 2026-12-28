use super::*;

fn file(name: &str) -> Tab {
    Tab::File(name.into())
}

fn at(tabs: &Tabs, name: &str) -> usize {
    tabs.index_of(&file(name).key()).unwrap()
}

fn titles(tabs: &Tabs, second: bool) -> Vec<String> {
    tabs.group_indices(second)
        .into_iter()
        .map(|i| tabs.title(i))
        .collect()
}

fn shown(tabs: &Tabs) -> (String, String) {
    let (a, b) = tabs.group_fronts().expect("split");
    (tabs.title(a), tabs.title(b))
}

fn split() -> Tabs {
    let mut tabs = Tabs::new(["p", "q", "a", "x", "b", "y", "c"].map(file).into(), 4);
    tabs.pinned = 2;
    tabs.group = Some(Group {
        members: ["q", "x", "y"].map(|name| file(name).key()).into(),
        shown: Some(file("x").key()),
        ..Default::default()
    });
    tabs
}

fn close_and_save(tabs: &mut Tabs, index: usize) {
    let closed = tabs.close(index);
    tabs.remember_closed(closed);
}

fn reopen(tabs: &mut Tabs) {
    let Some(ClosedTab::Tool(closed)) = tabs.closed.pop() else {
        panic!("expected a closed tool");
    };
    tabs.reveal(*closed);
}

#[test]
fn the_clicked_group_gets_the_new_tab_and_the_other_selection_stays_put() {
    let mut tabs = split();
    assert_eq!(shown(&tabs), ("b".into(), "x".into()));
    let new = tabs.insert_in_group(file("d"), true, None);
    assert_eq!(tabs.front, new);
    assert_eq!(titles(&tabs, true), ["q", "x", "y", "d"]);
    assert_eq!(shown(&tabs), ("b".into(), "d".into()));
    tabs.reveal(file("e"));
    assert_eq!(titles(&tabs, true), ["q", "x", "y", "d", "e"]);
    tabs.insert_in_group(file("f"), false, Some(at(&tabs, "x")));
    assert_eq!(titles(&tabs, false), ["p", "a", "b", "c", "f"]);
    assert_eq!(shown(&tabs), ("f".into(), "e".into()));
    tabs.insert_in_group(file("g"), true, Some(at(&tabs, "x")));
    assert_eq!(titles(&tabs, true), ["q", "x", "g", "y", "d", "e"]);
    tabs.insert_in_group(file("h"), true, Some(usize::MAX));
    assert_eq!(titles(&tabs, true), ["q", "x", "g", "y", "d", "e", "h"]);
    let prior = tabs.list.len();
    tabs.reveal_in_group(file("a"), true);
    assert_eq!(tabs.list.len(), prior);
    assert_eq!(shown(&tabs), ("a".into(), "h".into()));
    assert!(!tabs.in_group(tabs.front));
}

#[test]
fn pinned_anchors_and_reordering_never_cross_the_pin_partition_or_disturb_siblings() {
    let mut tabs = split();
    let front = tabs.front;
    tabs.move_tab(at(&tabs, "a"), at(&tabs, "c"));
    assert_eq!(titles(&tabs, false), ["p", "b", "c", "a"]);
    assert_eq!(titles(&tabs, true), ["q", "x", "y"]);
    assert_eq!(tabs.group_indices(true), [1, 3, 5]);
    assert_ne!(tabs.front, front);
    assert_eq!(shown(&tabs), ("b".into(), "x".into()));
    // "q" is pinned and "x" is not; "x" and "y" stand beside each other in their strip only.
    assert_eq!(tabs.neighbor(at(&tabs, "q"), true), None);
    assert_eq!(tabs.neighbor(at(&tabs, "x"), false), None);
    assert_eq!(tabs.neighbor(at(&tabs, "x"), true), Some(at(&tabs, "y")));
    assert_eq!(tabs.neighbor(at(&tabs, "y"), true), None);
    tabs.move_tab(at(&tabs, "q"), at(&tabs, "y"));
    tabs.move_tab(at(&tabs, "a"), at(&tabs, "p"));
    assert_eq!(titles(&tabs, false), ["p", "a", "b", "c"]);
    assert_eq!(titles(&tabs, true), ["q", "x", "y"]);
    tabs.insert_in_group(file("first"), false, Some(at(&tabs, "p")));
    assert_eq!(at(&tabs, "first"), tabs.pinned);
    tabs.insert_in_group(file("second"), true, Some(at(&tabs, "q")));
    assert_eq!(at(&tabs, "second"), tabs.pinned);
    assert_eq!(titles(&tabs, true), ["q", "second", "x", "y"]);
    assert_eq!(titles(&tabs, false), ["p", "first", "a", "b", "c"]);
    tabs.preview = Some("x".into());
    tabs.pin(at(&tabs, "x"));
    assert!(tabs.preview.is_none());
    assert_eq!(tabs.pinned, 3);
    assert_eq!(titles(&tabs, true), ["q", "x", "second", "y"]);
    tabs.unpin(at(&tabs, "q"));
    assert_eq!(titles(&tabs, true), ["x", "q", "second", "y"]);
    assert_eq!(tabs.pinned, 2);
}

#[test]
fn moving_a_tab_keeps_the_source_selection_or_its_mru_then_collapses_an_empty_source() {
    let mut tabs = Tabs::new(["a", "b", "c", "d"].map(file).into(), 0);
    tabs.move_to_group(3, true, true, true);
    tabs.focus(at(&tabs, "c"));
    tabs.focus(at(&tabs, "a"));
    tabs.move_to_group(at(&tabs, "a"), true, false, false);
    assert_eq!(titles(&tabs, true), ["d", "a"]);
    assert_eq!(shown(&tabs), ("c".into(), "a".into()));
    assert!(tabs.group.as_ref().is_some_and(|g| g.down && g.before));
    tabs.move_to_group(at(&tabs, "b"), true, false, false);
    assert_eq!(shown(&tabs), ("c".into(), "b".into()));
    tabs.close(at(&tabs, "b"));
    assert_eq!(shown(&tabs), ("c".into(), "a".into()));
    tabs.move_to_group(at(&tabs, "c"), true, false, false);
    assert!(tabs.group.is_none());
    assert_eq!(titles(&tabs, false), ["d", "a", "c"]);
    assert_eq!(tabs.title(tabs.front), "c");
}

#[test]
fn close_uses_each_groups_mru_and_never_steals_focus_from_the_other_group() {
    let mut tabs = split();
    for name in ["q", "y", "x", "c", "a"] {
        tabs.focus(at(&tabs, name));
    }
    assert_eq!(shown(&tabs), ("a".into(), "x".into()));
    tabs.close(at(&tabs, "x"));
    assert_eq!(shown(&tabs), ("a".into(), "y".into()));
    assert_eq!(tabs.title(tabs.front), "a");
    tabs.close(at(&tabs, "a"));
    assert_eq!(shown(&tabs), ("c".into(), "y".into()));
    tabs.focus(at(&tabs, "y"));
    tabs.close(at(&tabs, "y"));
    assert_eq!(shown(&tabs), ("c".into(), "q".into()));
    tabs.close(at(&tabs, "q"));
    assert!(tabs.group.is_none());
    assert_eq!(tabs.title(tabs.front), "c");
    assert_eq!(tabs.pinned, 1);
}

#[test]
fn restored_groups_discard_missing_members_and_close_to_a_visual_neighbour() {
    let mut tabs = split();
    let group = tabs.group.as_mut().unwrap();
    group.members.extend([file("x").key(), file("gone").key()]);
    group.shown = Some(file("b").key());
    tabs.settle_groups();
    assert_eq!(tabs.group.as_ref().unwrap().members.len(), 3);
    assert_eq!(shown(&tabs), ("b".into(), "q".into()));
    tabs.close(at(&tabs, "b"));
    assert_eq!(shown(&tabs), ("c".into(), "q".into()));
    tabs.close(at(&tabs, "c"));
    assert_eq!(shown(&tabs), ("a".into(), "q".into()));
    tabs.close(at(&tabs, "a"));
    tabs.close(at(&tabs, "p"));
    assert!(tabs.group.is_none());
    assert_eq!(tabs.title(tabs.front), "q");
    tabs.retain(|_| false);
    assert!(tabs.list.is_empty() && tabs.front().is_none() && tabs.group.is_none());
    assert_eq!(tabs.pinned, 0);
    assert!(tabs.by_recency().is_empty());
    tabs.step(true);
    tabs.insert_in_group(file("fresh"), true, None);
    assert_eq!(tabs.front, 0);
    assert!(!tabs.in_group(0));
}

#[test]
fn cycling_and_recent_order_stay_in_the_group_even_for_interleaved_strips() {
    let mut tabs = split();
    tabs.step(true);
    assert_eq!(tabs.title(tabs.front), "c");
    tabs.step(true);
    assert_eq!(tabs.title(tabs.front), "p");
    tabs.step(false);
    assert_eq!(tabs.title(tabs.front), "c");
    tabs.step_where(true, |tab| tab.title() == "x");
    assert_eq!(tabs.title(tabs.front), "c");
    tabs.focus(at(&tabs, "x"));
    tabs.step(false);
    assert_eq!(tabs.title(tabs.front), "q");
    tabs.recent();
    assert_eq!(tabs.title(tabs.front), "x");
    assert_eq!(
        tabs.by_recency(),
        [at(&tabs, "x"), at(&tabs, "q"), at(&tabs, "y")]
    );
    assert_eq!(tabs.active_indices(), [1, 3, 5]);
    assert_eq!(shown(&tabs), ("c".into(), "x".into()));
}

#[test]
fn a_reopened_tab_keeps_its_group_slot_pin_and_color_even_if_pins_changed() {
    let mut tabs = split();
    tabs.pin(at(&tabs, "x"));
    tabs.colors.insert(file("x").key(), "#112233".into());
    let x = at(&tabs, "x");
    close_and_save(&mut tabs, x);
    tabs.unpin(at(&tabs, "q"));
    tabs.focus(at(&tabs, "a"));
    tabs.preview = Some("x".into());
    reopen(&mut tabs);
    assert_eq!(shown(&tabs), ("a".into(), "x".into()));
    assert!(tabs.front < tabs.pinned && tabs.preview.is_none());
    assert_eq!(titles(&tabs, true), ["x", "q", "y"]);
    assert_eq!(tabs.colors[&file("x").key()], "#112233");
    // Editor navigation records the close before reconciliation removes the tab.
    tabs.remember_closed(file("b"));
    tabs.retain(|tab| tab.title() != "b");
    reopen(&mut tabs);
    assert_eq!(titles(&tabs, false), ["p", "a", "b", "c"]);
    assert_eq!(tabs.title(tabs.front), "b");
}

#[test]
fn reopening_after_the_source_split_disappears_uses_the_live_active_group() {
    let mut tabs = Tabs::new(["a", "b", "c"].map(file).into(), 0);
    tabs.move_to_group(1, true, false, false);
    close_and_save(&mut tabs, 1);
    assert!(tabs.group.is_none());
    tabs.move_to_group(at(&tabs, "c"), true, false, false);
    tabs.focus(at(&tabs, "a"));
    reopen(&mut tabs);
    assert_eq!(titles(&tabs, false), ["a", "b"]);
    assert_eq!(titles(&tabs, true), ["c"]);
    assert_eq!(tabs.title(tabs.front), "b");
}

#[test]
fn replacing_an_inactive_draft_preserves_its_group_pin_color_and_recent_identity() {
    let mut tabs = split();
    let chat = tabs.insert_in_group(Tab::Chat, true, None);
    assert_eq!(tabs.insert_in_group(Tab::Chat, false, None), chat);
    assert!(tabs.in_group(chat));
    tabs.pin(chat);
    let slot = tabs.front;
    tabs.colors.insert(Tab::Chat.key(), "#456789".into());
    tabs.focus(at(&tabs, "b"));
    let id = Uuid::from_u128(7);
    let key = Tab::Conversation(id, String::new()).key();
    assert!(matches!(
        tabs.replace_tab(slot, Tab::Conversation(id, "test".into())),
        Some(Tab::Chat)
    ));
    assert_eq!(tabs.group_fronts().unwrap().1, slot);
    assert!(slot < tabs.pinned && tabs.in_group(slot));
    assert_eq!(tabs.colors[&key], "#456789");
    assert!(tabs.index_of("Chat").is_none());
    assert!(tabs.replace_tab(slot, file("b")).is_none());
    assert_eq!(tabs.list[slot].key(), key);
    tabs.focus(at(&tabs, "y"));
    tabs.close(tabs.front);
    assert_eq!(tabs.front, slot);
    tabs.reveal(Tab::Conversation(id, "different title".into()));
    assert_eq!(tabs.front, slot);
}

#[test]
fn recency_survives_more_than_sixty_four_tabs_and_repeated_closes() {
    let mut tabs = Tabs::new((0..132).map(|n| file(&n.to_string())).collect(), 0);
    for n in (0..132).step_by(2).chain((1..132).step_by(2)) {
        tabs.focus(n);
    }
    for expected in (0..132).step_by(2).chain((1..132).step_by(2)).rev() {
        assert_eq!(tabs.title(tabs.front), expected.to_string());
        tabs.close(tabs.front);
    }
    assert!(tabs.list.is_empty());
}

#[test]
fn a_move_by_one_slot_skips_the_other_strip_and_keeps_the_exact_front_and_side() {
    let mut tabs = split();
    tabs.side = Some(at(&tabs, "c"));
    let b = at(&tabs, "b");
    tabs.move_tab(b, b + 1);
    assert_eq!(titles(&tabs, false), ["p", "a", "c", "b"]);
    assert_eq!(titles(&tabs, true), ["q", "x", "y"]);
    assert_eq!(tabs.title(tabs.front), "b");
    assert_eq!(tabs.title(tabs.beside().unwrap()), "c");
    let b = at(&tabs, "b");
    tabs.move_tab(b, b - 1);
    assert_eq!(titles(&tabs, false), ["p", "a", "b", "c"]);
    assert_eq!(tabs.title(tabs.front), "b");
    assert_eq!(tabs.title(tabs.beside().unwrap()), "c");
}

#[test]
fn closing_the_last_tab_has_no_phantom_selection_and_a_normal_open_is_fresh() {
    let mut tabs = Tabs::new(vec![Tab::Browser], 0);
    tabs.pin(0);
    tabs.colors.insert(Tab::Browser.key(), "#123456".into());
    close_and_save(&mut tabs, 0);
    assert!(tabs.front().is_none());
    assert!(tabs.by_recency().is_empty());
    assert!(tabs.colors.is_empty());
    tabs.reveal(file("first"));
    // An ordinary open is separate from the history action, even for a singleton.
    tabs.reveal(Tab::Browser);
    assert_eq!(titles(&tabs, false), ["first", "Browser"]);
    assert_eq!(tabs.pinned, 0);
    reopen(&mut tabs);
    assert_eq!(titles(&tabs, false), ["first", "Browser"]);
    assert_eq!(tabs.front, 1);
    assert_eq!(tabs.pinned, 0);
}

#[test]
fn the_first_and_last_terminal_panes_keep_their_strip_and_its_successor() -> std::io::Result<()> {
    // A directory cannot run a worker. The two failed sessions give us actual
    // terminal identities without launching a shell or depending on a PTY.
    let root = tempfile::tempdir()?;
    let sessions = ruca_sessions::Store::at(root.path())?;
    for _ in 0..2 {
        assert!(sessions.start(root.path(), &[], root.path()).is_err());
    }
    let ids = sessions.list()?;
    assert_eq!(ids.len(), 2);
    let leaf = |id| -> std::io::Result<_> {
        Ok(Box::new(Split::Leaf(Terminal::attach(sessions.open(id)?)?)))
    };
    let (left, right) = (ids[0].id, ids[1].id);
    let mut tabs = Tabs::new(vec![file("a"), file("b"), file("c")], 0);
    tabs.move_to_group(2, true, false, false);
    let slot = tabs.insert_in_group(
        Tab::Terminal(Split::Branch {
            ratio: Default::default(),
            down: false,
            first: leaf(left)?,
            second: leaf(right)?,
        }),
        true,
        None,
    );
    tabs.colors.insert(left.to_string(), "ink".into());
    tabs.focus(1);
    assert_eq!(tabs.remove_pane(slot, left).unwrap().id(), left);
    assert_eq!(tabs.group_fronts(), Some((1, slot)));
    assert_eq!(tabs.colors[&right.to_string()], "ink");
    assert!(tabs.in_group(slot));
    tabs.focus(slot);
    assert_eq!(tabs.remove_pane(slot, right).unwrap().id(), right);
    assert_eq!(tabs.front, 2);
    assert_eq!(shown(&tabs), ("b".into(), "c".into()));
    assert!(tabs.colors.is_empty());
    Ok(())
}

#[test]
fn a_tab_dropped_at_any_place_goes_there_and_no_other_changes_its_order() {
    let keys = |tabs: &Tabs| tabs.list.iter().map(Tab::key).collect::<HashSet<_>>();
    let start = split();
    for name in ["p", "q", "a", "x", "b", "y", "c"] {
        for second in [false, true] {
            for place in 0..6 {
                let mut tabs = split();
                let from = at(&tabs, name);
                let own = tabs.in_group(from);
                let mut strips = [false, true].map(|second| titles(&tabs, second));
                // The strip without the tab, then the tab before the one that stood at `place`.
                let into = &mut strips[usize::from(second)];
                let place_now = place.min(into.len());
                let gone = into.iter().take(place_now).filter(|t| *t == name).count();
                into.retain(|t| t != name);
                let pins = into
                    .iter()
                    .filter(|t| ["p", "q"].contains(&t.as_str()))
                    .count();
                let place_now = if from < 2 {
                    (place_now - gone).min(pins)
                } else {
                    (place_now - gone).max(pins)
                };
                into.insert(place_now, name.into());
                if own != second {
                    strips[usize::from(own)].retain(|t| t != name);
                }

                tabs.drop_tab(from, second, place);
                let now = [false, true].map(|second| titles(&tabs, second));
                assert_eq!(now, strips, "{name} {second} {place}");
                assert_eq!((keys(&tabs), tabs.pinned), (keys(&start), 2));
                assert!(at(&tabs, name) < 2 || !["p", "q"].contains(&name));
                // The tab shows where it went, and each group still shows one of its own.
                let (a, b) = tabs.group_fronts().unwrap();
                assert!(!tabs.in_group(a) && tabs.in_group(b));
                if own != second {
                    assert_eq!(tabs.title(tabs.front), name);
                } else {
                    assert_eq!(shown(&tabs), shown(&start));
                }
            }
        }
    }
}

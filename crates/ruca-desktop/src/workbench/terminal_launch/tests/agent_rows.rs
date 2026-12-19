use super::{terminal, window};
use crate::{Desktop, Tab, egui, split::Split, tabs::Tabs};
use egui_kittest::{Harness, kittest::Queryable};
use std::{io, time::Instant};

#[test]
fn agent_row_menu_marks_only_its_pane_and_open_focuses_it_after_a_reorder() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, folder) = window(temp.path())?;
    let mut left = terminal(&app, &folder)?;
    let mut right = terminal(&app, &folder)?;
    left.title = "claude".into();
    left.name = Some("Build logs".into());
    left.defer_focus();
    right.title = "codex".into();
    right.name = Some("Check lint".into());
    let inputs = [left.input_id(), right.input_id()];
    let selected = left.id();
    let split = Split::Branch {
        ratio: Default::default(),
        down: false,
        first: Box::new(Split::Leaf(left)),
        second: Box::new(Split::Leaf(right)),
    };
    app.benches
        .insert(folder.clone(), Tabs::new(vec![Tab::Terminal(split)], 0));
    let mut h = Harness::builder()
        .with_size(egui::vec2(1320., 860.))
        .build_state(
            |ctx, app: &mut Desktop| {
                // Local worker records provide real pane IDs. Keep them on the live
                // list without launching either provider or depending on timers.
                app.polled_at = Instant::now();
                for pane in app
                    .benches
                    .values_mut()
                    .flat_map(|tabs| tabs.terminals_mut())
                    .flat_map(|s| s.leaves_mut())
                {
                    pane.ended = false;
                }
                app.show(ctx);
            },
            app,
        );
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(inputs[1]));
    h.get_all_by_label("Build logs")
        .min_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap()
        .click_secondary();
    h.run_steps(4);
    h.get_by_label("Mark Unread").click();
    h.run_steps(4);
    assert_eq!(h.state().unread_threads(), 1);
    assert!(h.state().session_marks(&folder).1);
    let check = |app: &Desktop| {
        let panes = app.benches[&folder].terminals().next().unwrap().leaves();
        let target = panes.iter().find(|pane| pane.id() == selected).unwrap();
        let other = panes.iter().find(|pane| pane.id() != selected).unwrap();
        assert!(app.inbox.unread(target));
        assert!(!app.inbox.unread(other));
    };
    check(h.state());
    h.get_all_by_label("Build logs")
        .min_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap()
        .click_secondary();
    h.run_steps(4);
    h.get_by_label("Mark Read").click();
    h.run_steps(4);
    assert_eq!(h.state().unread_threads(), 0);
    h.state_mut().mark_threads(&[selected], false);
    h.run_steps(3);
    h.get_all_by_label("Build logs")
        .min_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
        .unwrap()
        .click_secondary();
    h.run_steps(3);
    if let Some(Split::Branch { first, second, .. }) = h
        .state_mut()
        .benches
        .get_mut(&folder)
        .unwrap()
        .terminals_mut()
        .next()
    {
        std::mem::swap(first, second);
    }
    h.run_steps(4);
    h.get_by_label("Open session").click();
    h.run_steps(4);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(inputs[0]));
    assert_eq!(h.state().unread_threads(), 0);
    Ok(())
}

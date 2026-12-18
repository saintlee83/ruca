use super::{pretend_active, split_window};
use crate::terminal::preview;
use egui_kittest::kittest::Queryable;
use std::io;

#[test]
fn preview_does_not_mark_a_pane_read_or_move_to_it_until_requested() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut h, ids) = split_window(temp.path(), false)?;
    let (workspace, session) = pretend_active(&mut h, 0, true);
    h.state_mut().mark_threads(&[session], false);
    preview::open(&h.ctx, &workspace, session);
    h.run_steps(5);
    h.get_by_label("Terminal preview");
    assert_eq!(h.state().unread_threads(), 1);
    h.get_by_label("Close preview").click();
    h.run_steps(5);
    assert!(h.query_by_label("Terminal preview").is_none());
    assert_eq!(h.state().unread_threads(), 1);
    preview::open(&h.ctx, &workspace, session);
    h.run_steps(4);
    h.get_by_label("Go to terminal").click();
    h.run_steps(6);
    assert!(h.query_by_label("Terminal preview").is_none());
    assert_eq!(h.state().unread_threads(), 0);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(ids[0]));
    Ok(())
}

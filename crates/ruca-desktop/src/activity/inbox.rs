use super::{Ask, Thread};
use eframe::egui::{self, Key, Modifiers, Ui};
use ruca_sessions::Uuid;
use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

#[derive(Default)]
pub(crate) struct Inbox {
    pub(super) query: String,
    pub(super) composing: bool,
    pub(super) unread_only: bool,
    pub(super) selected: HashSet<Uuid>,
    pub(super) cursor: Option<Uuid>,
    pub(super) focus: bool,
    pub(super) scroll: bool,
    kept: HashSet<Uuid>,
    pub(super) marked_unread: HashSet<Uuid>,
    cleared: HashMap<Uuid, Option<Instant>>,
    anchor: Option<Uuid>,
}

impl Inbox {
    pub(crate) fn unread(&self, pane: &crate::terminal::Terminal) -> bool {
        pane.unseen || pane.rung || self.marked_unread.contains(&pane.id())
    }

    pub(crate) fn toggle(&mut self, show: bool) {
        self.focus = show;
        self.kept.clear();
        self.selected.clear();
        self.anchor = None;
        self.cursor = None;
    }

    #[cfg(test)]
    pub(super) fn visible(&mut self, rows: &mut Vec<Thread>) {
        self.matching(rows, |_| true);
    }

    pub(super) fn matching(&mut self, rows: &mut Vec<Thread>, matches: impl Fn(&Thread) -> bool) {
        let live: HashSet<_> = rows.iter().map(|t| t.pane).collect();
        self.cleared.retain(|pane, _| live.contains(pane));
        self.kept.retain(|pane| live.contains(pane));
        self.marked_unread.retain(|pane| live.contains(pane));
        rows.retain(|t| {
            if t.unread || !t.clearable() || self.cleared.get(&t.pane) != Some(&t.quiet_since) {
                self.cleared.remove(&t.pane);
            }
            !self.cleared.contains_key(&t.pane)
                && (!self.unread_only || t.unread || self.kept.contains(&t.pane))
                && matches(t)
        });
        let visible: HashSet<_> = rows.iter().map(|t| t.pane).collect();
        self.selected.retain(|pane| visible.contains(pane));
        if !rows.iter().any(|t| Some(t.pane) == self.cursor) {
            self.cursor = rows.first().map(|t| t.pane);
        }
        if !rows.iter().any(|t| Some(t.pane) == self.anchor) {
            self.anchor = None;
        }
    }

    pub(super) fn clear(&mut self, t: &Thread) {
        if t.clearable() {
            self.cleared.insert(t.pane, t.quiet_since);
            self.kept.remove(&t.pane);
            self.selected.remove(&t.pane);
        }
    }

    pub(super) fn keep_opened(&mut self, pane: Uuid) {
        self.marked_unread.remove(&pane);
        if self.unread_only {
            self.kept.insert(pane);
        }
    }

    pub(super) fn pick(&mut self, rows: &[Thread], pane: Uuid, range: bool) {
        self.cursor = Some(pane);
        if range
            && let Some(start) = rows.iter().position(|r| Some(r.pane) == self.anchor)
            && let Some(end) = rows.iter().position(|r| r.pane == pane)
        {
            self.selected
                .extend(rows[start.min(end)..=start.max(end)].iter().map(|t| t.pane));
        } else {
            if !self.selected.insert(pane) {
                self.selected.remove(&pane);
            }
            self.anchor = Some(pane);
        }
    }

    pub(super) fn select(&mut self, rows: &[Thread], unread: Option<bool>) {
        self.selected = rows
            .iter()
            .filter(|t| unread.is_none_or(|u| t.unread == u))
            .map(|t| t.pane)
            .collect();
        self.anchor = None;
    }

    pub(super) fn filter(&mut self) {
        self.kept.clear();
        self.selected.clear();
        self.anchor = None;
        self.focus = true;
    }

    fn handle(&mut self, rows: &[Thread], key: Key, shift: bool) -> Option<Ask> {
        let at = rows.iter().position(|t| Some(t.pane) == self.cursor)?;
        let row = &rows[at];
        let next = rows.get(at + 1);
        let prev = at.checked_sub(1).map(|i| &rows[i]);
        let mut move_to = |target: Option<&Thread>| {
            if let Some(t) = target {
                self.cursor = Some(t.pane);
                self.scroll = true;
            }
        };
        match key {
            Key::J | Key::ArrowDown => move_to(next),
            Key::K | Key::ArrowUp => move_to(prev),
            Key::X => self.pick(rows, row.pane, shift),
            Key::Enter => return Some(row.open()),
            Key::U => {
                if self.unread_only && row.unread && !self.kept.contains(&row.pane) {
                    move_to(next.or(prev));
                }
                return Some(Ask::Read(vec![row.pane], row.unread));
            }
            Key::E | Key::Backspace if row.clearable() => {
                move_to(next.or(prev));
                return Some(Ask::Clear(vec![row.pane]));
            }
            Key::Escape => {
                self.selected.clear();
                self.anchor = None;
            }
            _ => {}
        }
        None
    }

    /// Never consume typing or navigation from an editor, terminal, menu or other pane.
    pub(super) fn keys(&mut self, ui: &mut Ui, rows: &[Thread]) -> (bool, Option<Ask>) {
        let focus = ui.interact(
            egui::Rect::from_min_size(ui.cursor().min, egui::Vec2::ZERO),
            ui.id().with("activity-keyboard"),
            egui::Sense::focusable_noninteractive(),
        );
        if std::mem::take(&mut self.focus) {
            focus.request_focus();
        }
        if rows.is_empty() || !focus.has_focus() || egui::Popup::is_any_open(ui.ctx()) {
            return (false, None);
        }
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                focus.id,
                egui::EventFilter {
                    vertical_arrows: true,
                    escape: true,
                    ..Default::default()
                },
            )
        });
        let pressed = ui.input_mut(|input| {
            let modifiers = input.modifiers;
            if modifiers.alt || modifiers.command || modifiers.ctrl || modifiers.mac_cmd {
                return None;
            }
            let keys = [
                Key::J,
                Key::K,
                Key::ArrowDown,
                Key::ArrowUp,
                Key::U,
                Key::X,
                Key::Enter,
                Key::E,
                Key::Backspace,
                Key::Escape,
            ];
            keys.into_iter()
                .find(|key| {
                    (!modifiers.shift || *key == Key::X)
                        && input.consume_key(
                            if modifiers.shift {
                                Modifiers::SHIFT
                            } else {
                                Modifiers::NONE
                            },
                            *key,
                        )
                })
                .map(|key| (key, modifiers.shift))
        });
        (
            true,
            pressed.and_then(|(key, shift)| self.handle(rows, key, shift)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(unread: bool) -> Thread {
        Thread {
            pane: Uuid::new_v4(),
            unread,
            quiet_since: Some(Instant::now()),
            status: if unread { "Done" } else { "Idle" },
            workspace: "/demo".into(),
            tab: 0,
            agent: "codex",
            title: "Test".into(),
        }
    }

    #[test]
    fn selections_follow_pane_ids_and_shift_uses_the_display_order() {
        let mut rows = vec![fixture(false), fixture(true), fixture(false)];
        let mut inbox = Inbox::default();
        inbox.visible(&mut rows);
        inbox.handle(&rows, Key::X, false);
        inbox.handle(&rows, Key::J, false);
        inbox.handle(&rows, Key::J, false);
        inbox.handle(&rows, Key::X, true);
        assert_eq!(inbox.selected.len(), 3);
        inbox.select(&rows, Some(true));
        assert_eq!(inbox.selected, HashSet::from([rows[1].pane]));
        rows.reverse();
        inbox.visible(&mut rows);
        assert_eq!(inbox.cursor, Some(rows[0].pane));
        inbox.handle(&rows, Key::J, false);
        assert!(
            matches!(inbox.handle(&rows,Key::U,false),Some(Ask::Read(ids,true)) if ids==[rows[1].pane])
        );
        inbox.handle(&rows, Key::K, false);
        assert!(
            matches!(inbox.handle(&rows,Key::Enter,false),Some(Ask::Open(_,id)) if id==rows[0].pane)
        );
        inbox.handle(&rows, Key::Escape, false);
        assert!(inbox.selected.is_empty());
    }

    #[test]
    fn clearing_keeps_live_work_and_new_activity_returns() {
        let mut inbox = Inbox::default();
        let mut rows = vec![fixture(false), fixture(false), fixture(true)];
        rows[1].status = "Working";
        rows[2].status = "Needs attention";
        let idle = rows[0].pane;
        for row in &rows {
            inbox.clear(row);
        }
        assert_eq!(inbox.cleared.len(), 1);
        let mut visible = rows.clone();
        inbox.visible(&mut visible);
        assert_eq!(visible.len(), 2);
        rows[0].quiet_since = Some(Instant::now() + std::time::Duration::from_secs(1));
        inbox.visible(&mut rows);
        assert_eq!(rows.len(), 3);
        assert_eq!(inbox.cursor, Some(rows[1].pane));
        inbox.unread_only = true;
        inbox.keep_opened(idle);
        inbox.visible(&mut rows);
        assert_eq!(rows.len(), 2);
        inbox.filter();
        inbox.visible(&mut rows);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].unread);
    }

    #[test]
    fn shortcuts_are_scoped_to_the_list_and_leave_text_entry_alone() {
        use egui_kittest::kittest::Queryable;
        let mut rows = vec![fixture(false), fixture(true)];
        let second = rows[1].pane;
        let mut inbox = Inbox::default();
        inbox.toggle(true);
        let mut input = String::new();
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            move |ui, inbox: &mut Inbox| {
                inbox.visible(&mut rows);
                inbox.keys(ui, &rows);
                ui.text_edit_singleline(&mut input);
            },
            inbox,
        );
        h.run_steps(2);
        h.key_press(Key::J);
        h.run_steps(2);
        assert_eq!(h.state().cursor, Some(second));
        h.key_press(Key::X);
        h.run_steps(2);
        assert!(h.state().selected.contains(&second));
        h.key_press(Key::ArrowUp);
        h.run_steps(2);
        assert_ne!(h.state().cursor, Some(second));
        h.key_press(Key::ArrowDown);
        h.run_steps(2);
        assert_eq!(h.state().cursor, Some(second));
        h.key_press(Key::Escape);
        h.run_steps(2);
        assert!(h.state().selected.is_empty());
        h.key_press(Key::X);
        h.run_steps(2);
        assert!(h.state().selected.contains(&second));
        h.get_by_role(egui::accesskit::Role::TextInput).click();
        h.run_steps(2);
        h.key_press(Key::K);
        h.key_press(Key::X);
        h.run_steps(2);
        assert_eq!(h.state().cursor, Some(second));
        assert!(h.state().selected.contains(&second));
    }
}

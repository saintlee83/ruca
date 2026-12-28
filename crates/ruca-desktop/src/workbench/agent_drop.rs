//! Open, resume or drop an Agents conversation. Keep the target workspace
//! untouched until navigation has settled any edits in the starting one.
use super::{Desktop, Navigation, Path, PathBuf, Tab, Uuid, egui, theme};
use egui::{DragAndDrop, PointerButton, Response, Ui};

pub(crate) enum SessionTarget {
    Open,
    NewTab(String),
    /// A drop names the side under the pointer in the workspace shown.
    Drop(bool),
}

struct SessionDrag {
    source: PathBuf,
    chat: Uuid,
}

pub(crate) fn begin(row: &Response, workspace: &Path, chat: Uuid) {
    row.dnd_set_drag_payload(SessionDrag {
        source: workspace.to_owned(),
        chat,
    });
}

impl Desktop {
    /// Claim the drop before individual panes check for their own drag types.
    /// Painting a highlight alone must never switch the active group.
    pub(super) fn session_drop(&mut self, ui: &Ui, workspace: &Path, index: usize) -> bool {
        let Some(drag) = DragAndDrop::payload::<SessionDrag>(ui.ctx()) else {
            return false;
        };
        let area = ui.max_rect().intersect(ui.clip_rect());
        if drag.source != workspace
            || self.workspace.as_deref() != Some(workspace)
            || self.next.is_some()
            || !area.is_positive()
            || !ui.rect_contains_pointer(area)
            || ui.memory(|m| m.top_modal_layer().is_some())
            || egui::Popup::is_any_open(ui.ctx())
        {
            return false;
        }
        if !ui.input(|i| i.pointer.button_released(PointerButton::Primary)) {
            let painter = ui.ctx().layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                ui.id().with("conversation-drop"),
            ));
            let ring = theme::palette(ui.ctx()).ring;
            painter.rect(
                area.shrink(3.0),
                6,
                ring.gamma_multiply(0.12),
                (2.0, ring),
                egui::StrokeKind::Inside,
            );
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            return false;
        }
        DragAndDrop::clear_payload(ui.ctx());
        let second = self
            .benches
            .get(workspace)
            .is_some_and(|tabs| tabs.in_group(index));
        self.request_session(workspace, drag.chat, SessionTarget::Drop(second));
        ui.ctx().request_repaint();
        true
    }

    pub(crate) fn request_session(&mut self, workspace: &Path, id: Uuid, target: SessionTarget) {
        let Ok(chat) = self.sessions.chats().and_then(|c| c.info(id)) else {
            self.error = Some("This agent session is no longer available.".into());
            return;
        };
        let owner = self.workspace_of(&chat.cwd, workspace);
        if owner != workspace {
            // Folder All can show a session whose worktree isn't visible. Use
            // ordinary navigation so Cancel leaves both workbenches untouched.
            self.next = Some(Navigation::ResumeConversation(owner, id, target));
            return;
        }
        self.reveal_session(workspace, chat, target);
    }

    pub(crate) fn visit_agent_session(
        &mut self,
        workspace: PathBuf,
        id: Uuid,
        target: SessionTarget,
    ) {
        let Ok(chat) = self.sessions.chats().and_then(|c| c.info(id)) else {
            self.error = Some("This agent session is no longer available.".into());
            return;
        };
        if !ruca_workspace::reach::real(&workspace).is_ok_and(|cwd| cwd == chat.cwd) {
            self.error = Some("The session’s original folder is unavailable.".into());
            return;
        }
        // Creating even an empty bench before this visit would suppress
        // restoration of the saved tabs, pins and split groups.
        self.visit_activity(workspace.clone(), None);
        if self.workspace.as_ref() == Some(&workspace) && self.explorer.is_some() {
            // A drop across workspaces uses the saved active group of the
            // destination. The source group's index has no meaning here.
            let target = match target {
                SessionTarget::Drop(_) => SessionTarget::Drop(self.active_group(&workspace)),
                other => other,
            };
            self.reveal_session(&workspace, chat, target);
        }
    }

    fn reveal_session(
        &mut self,
        workspace: &Path,
        chat: ruca_sessions::chat::Conversation,
        target: SessionTarget,
    ) {
        let Some(tabs) = self.benches.get_mut(workspace) else {
            return;
        };
        match target {
            SessionTarget::Open => {
                self.chat_panes
                    .entry(workspace.to_owned())
                    .or_default()
                    .open(chat.id);
                tabs.reveal(Tab::Chat);
            }
            SessionTarget::NewTab(title) => tabs.reveal(Tab::Conversation(chat.id, title)),
            SessionTarget::Drop(second) => {
                let current = self
                    .chat_panes
                    .get(workspace)
                    .and_then(|chat| chat.conversation());
                let shown = tabs
                    .list
                    .iter()
                    .position(|t| matches!(t, Tab::Conversation(id, _) if *id == chat.id))
                    .or_else(|| {
                        tabs.list
                            .iter()
                            .position(|t| matches!(t, Tab::Chat) && current == Some(chat.id))
                    });
                if let Some(existing) = shown {
                    tabs.focus(existing);
                } else {
                    tabs.reveal_in_group(
                        Tab::Conversation(chat.id, chat.title.unwrap_or_default()),
                        second,
                    );
                }
            }
        }
        if matches!(tabs.front(), Some(Tab::Chat)) {
            if let Some(view) = self.chat_panes.get_mut(workspace) {
                view.focus_after_resume();
            }
        } else {
            self.conversations
                .entry(chat.id)
                .or_insert_with(|| crate::chat::Chat::of(chat.id))
                .focus_after_resume();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        right_sidebar::Activity, split::Split, tabs::Tabs, terminal::Terminal, tests::window,
    };
    use egui::{Event, Modifiers, Pos2};
    use egui_kittest::{Harness, kittest::Queryable};
    use ruca_sessions::chat::Provider;
    use std::{
        io,
        time::{Duration, Instant},
    };

    type Panel = Harness<'static, Desktop>;

    fn setup(dir: &Path, down: bool) -> io::Result<(Panel, PathBuf, Uuid, [egui::Id; 2])> {
        let mut h = window(dir)?;
        let workspace = h.state().workspace.clone().unwrap();
        let chat = h
            .state()
            .sessions
            .chats()?
            .create(&workspace, Provider::Codex)?;
        let record = || -> io::Result<Terminal> {
            let store = &h.state().sessions;
            let known = store.list()?;
            assert!(store.start(&workspace, &[], &workspace).is_err());
            let id = store
                .list()?
                .into_iter()
                .find(|s| !known.iter().any(|x| x.id == s.id))
                .unwrap()
                .id;
            Terminal::attach(store.open(id)?)
        };
        let (a, b) = (record()?, record()?);
        let ids = [a.input_id(), b.input_id()];
        let mut tabs = Tabs::new(
            vec![Tab::Terminal(Split::Leaf(a)), Tab::Terminal(Split::Leaf(b))],
            0,
        );
        tabs.move_to_group(1, true, down, false);
        tabs.focus(0);
        h.state_mut().benches.insert(workspace.clone(), tabs);
        h.state_mut().activity = Activity::Agents;
        h.state_mut().sidebar_open = false;
        h.state_mut().agent_list.again();
        let until = Instant::now() + Duration::from_secs(60);
        while h.query_by_label(&chat.to_string()).is_none() {
            assert!(Instant::now() < until, "the Agents list never appeared");
            h.run_steps(3);
            std::thread::sleep(Duration::from_millis(10));
        }
        h.run_steps(3);
        Ok((h, workspace, chat, ids))
    }

    fn point(h: &mut Panel, pos: Pos2, pressed: Option<bool>) {
        let input = h.input_mut();
        input.events.push(Event::PointerMoved(pos));
        if let Some(pressed) = pressed {
            input.events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        h.run_steps(2);
    }

    fn drag(h: &mut Panel, id: Uuid, to: Pos2) {
        let from = h
            .get_all_by_label(&id.to_string())
            .map(|node| node.rect().center())
            .max_by(|a, b| a.x.total_cmp(&b.x))
            .unwrap();
        point(h, from, Some(true));
        point(h, from - egui::vec2(14., 0.), None);
        assert!(DragAndDrop::has_payload_of_type::<SessionDrag>(&h.ctx));
        point(h, to, None);
    }

    #[test]
    fn drop_on_the_inactive_group_reopens_the_chat_without_writing_to_the_shell() -> io::Result<()>
    {
        for down in [false, true] {
            let root = tempfile::tempdir()?;
            let (mut h, path, id, [first, other]) = setup(root.path(), down)?;
            let front = |h: &Panel| h.state().benches[&path].front;
            let to = h.ctx.read_response(other).unwrap().rect.center();
            drag(&mut h, id, to);
            assert_eq!(front(&h), 0);
            point(&mut h, to, Some(false));
            h.run_steps(3);
            let tabs = &h.state().benches[&path];
            assert_eq!(tabs.group_fronts(), Some((0, 2)));
            assert!(matches!(tabs.front(), Some(Tab::Conversation(chat, _)) if *chat == id));
            assert_eq!(tabs.terminals().count(), 2);
            assert!(
                h.get_by_role(egui::accesskit::Role::MultilineTextInput)
                    .is_focused()
            );
            assert_eq!(h.state().sessions.list()?.len(), 2);
            // A second drop onto another group reveals the same tab in place.
            let to = h.ctx.read_response(first).unwrap().rect.center();
            drag(&mut h, id, to);
            point(&mut h, to, Some(false));
            h.run_steps(3);
            assert_eq!(h.state().benches[&path].list.len(), 3);
            assert_eq!(front(&h), 2);
            h.state_mut().close_or_ask(&path, 2);
            h.run_steps(3);
            assert_eq!(h.state().benches[&path].list.len(), 2);
            let to = h.ctx.read_response(first).unwrap().rect.center();
            drag(&mut h, id, to);
            point(&mut h, to, Some(false));
            h.run_steps(3);
            let tabs = &h.state().benches[&path];
            assert!(matches!(tabs.front(), Some(Tab::Conversation(chat, _)) if *chat == id));
            assert!(!tabs.in_group(tabs.front));
        }
        Ok(())
    }

    #[test]
    fn a_filtered_search_hit_still_drags_its_exact_chat_into_the_chosen_group() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut h, path, _, [_, other]) = setup(root.path(), false)?;
        let visible = crate::agent_list::fixture(
            &h.state().sessions,
            &path,
            Provider::Codex,
            "shared keyword",
            1,
        )?;
        crate::agent_list::fixture(
            &h.state().sessions,
            &path,
            Provider::Claude,
            "shared keyword",
            2,
        )?;
        h.state().sessions.chats()?.configure_vault_search(true)?;
        h.state_mut()
            .settings
            .agent_history
            .disabled
            .insert("claude".into());
        h.state_mut().agent_search = "shared keyword".into();
        h.state_mut().agent_list.again();
        let until = Instant::now() + Duration::from_secs(10);
        while h.state().agent_list.results.rows.is_empty() {
            assert!(Instant::now() < until);
            h.run_steps(3);
            std::thread::sleep(Duration::from_millis(10));
        }
        h.run_steps(3);
        assert_eq!(h.state().agent_list.results.rows.len(), 1);
        let from = h.get_by_label("Task 1").rect().center();
        let destination = h.ctx.read_response(other).unwrap().rect.center();
        point(&mut h, from, Some(true));
        point(&mut h, from - egui::vec2(14., 0.), None);
        point(&mut h, destination, None);
        point(&mut h, destination, Some(false));
        h.run_steps(3);
        let tabs = &h.state().benches[&path];
        assert!(tabs.in_group(tabs.front));
        assert!(matches!(tabs.front(), Some(Tab::Conversation(chat,_)) if *chat == visible));
        assert_eq!(tabs.terminals().count(), 2);
        Ok(())
    }

    #[test]
    fn escape_and_a_release_outside_the_group_do_not_change_tabs() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (mut h, path, id, [_, other]) = setup(root.path(), false)?;
        let to = h.ctx.read_response(other).unwrap().rect.center();
        drag(&mut h, id, to);
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        point(&mut h, to, Some(false));
        assert_eq!(h.state().benches[&path].list.len(), 2);
        let outside = egui::pos2(1200., 155.);
        drag(&mut h, id, outside);
        point(&mut h, outside, Some(false));
        assert_eq!(h.state().benches[&path].list.len(), 2);
        assert_eq!(h.state().benches[&path].front, 0);
        assert!(h.state().next.is_none());
        Ok(())
    }

    #[test]
    fn a_missing_chat_is_not_recreated_and_a_different_owner_waits_for_navigation() -> io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let path = h.state().workspace.clone().unwrap();
        let n = h.state().benches[&path].list.len();
        h.state_mut()
            .request_session(&path, Uuid::new_v4(), SessionTarget::Drop(false));
        assert!(h.state().error.is_some());
        assert_eq!(h.state().benches[&path].list.len(), n);
        let other = root.path().join("other");
        std::fs::create_dir(&other)?;
        let other = other.canonicalize()?;
        let id = h
            .state()
            .sessions
            .chats()?
            .create(&other, Provider::Claude)?;
        h.state_mut()
            .request_session(&path, id, SessionTarget::Drop(false));
        assert!(
            matches!(h.state().next, Some(Navigation::ResumeConversation(_, x, SessionTarget::Drop(false))) if x == id)
        );
        assert!(!h.state().benches.contains_key(&other));
        // The user's unsaved edit controls navigation, so cancelling must leave
        // the destination's saved layout and the source's live edit intact.
        let explorer = h.state_mut().explorer.as_mut().unwrap();
        explorer.preview(PathBuf::from("notes"))?;
        explorer.documents[explorer.active]
            .text
            .push_str(" unsaved");
        h.run_steps(4);
        h.get_by_label("Unsaved Changes");
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        assert_eq!(h.state().workspace.as_deref(), Some(path.as_path()));
        assert!(h.state().has_edits());
        assert!(h.state().next.is_none());
        assert!(!h.state().benches.contains_key(&other));
        h.state_mut()
            .request_session(&path, id, SessionTarget::Drop(false));
        h.run_steps(3);
        h.get_by_label("Don't Save").click();
        h.run_steps(6);
        assert_eq!(h.state().workspace.as_deref(), Some(other.as_path()));
        assert!(matches!(h.state().front_tab(), Some(Tab::Conversation(chat, _)) if *chat == id));
        Ok(())
    }
}

#[cfg(test)]
mod restoration_tests;

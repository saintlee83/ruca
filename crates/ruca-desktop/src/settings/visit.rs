//! Settings is an app page. It never creates, replaces or closes a workspace tab.
use super::Pane;
use crate::{Desktop, Page, focus};
use eframe::egui::{self, Id, Key, Modifiers, containers::panel::PanelState};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct Visit {
    from: Page,
    focus: Option<ReturnFocus>,
    returning: Restore,
    search: bool,
    confirm_escape: Option<Instant>,
    composing: bool,
}

#[derive(Default, PartialEq)]
enum Restore {
    #[default]
    Idle,
    Ready,
    AfterModal,
    AfterLayout,
    IfMounted,
}

struct ReturnFocus {
    page: Page,
    workspace: Option<PathBuf>,
    tab: Option<String>,
    widget: Id,
}

impl Visit {
    /// Return to the input saved before a sidebar click or menu took focus.
    pub(crate) fn restore_after_modal(&mut self) {
        self.returning = Restore::AfterModal;
    }

    /// Closing the last tab of a sibling remounts the remaining group.
    /// Verify that the saved control survived before requesting its ID.
    pub(crate) fn restore_after_layout(&mut self) {
        self.returning = Restore::AfterLayout;
    }

    /// A filename can commit on blur after entering Settings. Both the
    /// strip key and its source editor's widget ID follow that rename.
    pub(crate) fn remap_editor(
        &mut self,
        workspace: &std::path::Path,
        old: (String, Id),
        new: (String, Id),
    ) {
        if let Some(saved) = &mut self.focus
            && saved.page == Page::Workbench
            && saved.workspace.as_deref() == Some(workspace)
            && saved.tab.as_ref() == Some(&old.0)
            && saved.widget == old.1
        {
            saved.tab = Some(new.0);
            saved.widget = new.1;
        }
    }
}

impl Desktop {
    /// Remember text/terminal focus before a click on the rail or a popup takes it.
    pub(crate) fn settings_frame(&mut self, ctx: &egui::Context) {
        self.close_left_project(ctx);
        self.poll_project_saves(ctx);
        // A batch can pause at several dirty files. Keep the original
        // owner and any pending restoration until the entire plan settles.
        if self.page == Page::Settings
            || self.onboarding.is_some()
            || self.closing.is_some()
            || matches!(self.next, Some(crate::Navigation::CloseFile { .. }))
        {
            return;
        }
        // egui still sees the closed modal for one pass. Defer once without
        // polling or taking focus from a different dialog.
        let restore = std::mem::take(&mut self.settings_visit.returning);
        if restore == Restore::AfterLayout {
            self.settings_visit.returning = Restore::IfMounted;
            ctx.request_repaint();
            return;
        }
        if restore == Restore::AfterModal && ctx.memory(|m| m.top_modal_layer().is_some()) {
            self.settings_visit.returning = Restore::Ready;
            ctx.request_repaint();
            return;
        }
        if restore != Restore::Idle {
            if let Some(saved) = self.settings_visit.focus.take()
                && saved.page == self.page
                && self.workspace == saved.workspace
                && saved.tab == self.front_tab().map(crate::tabs::Tab::key)
                && (restore != Restore::IfMounted
                    || (ctx
                        .read_response(saved.widget)
                        .is_some_and(|field| field.enabled())
                        && ctx.memory(|m| m.focused().is_none() && m.top_modal_layer().is_none())
                        && !egui::Popup::is_any_open(ctx)
                        && ctx.input(|i| i.focused && !i.pointer.any_pressed())))
            {
                ctx.memory_mut(|m| m.request_focus(saved.widget));
            }
        } else if self.form.is_none()
            && !matches!(
                self.next,
                Some(
                    crate::Navigation::ResumeConversation(..)
                        | crate::Navigation::AgentSession(..)
                        | crate::Navigation::ChatActivity(..)
                        | crate::Navigation::Bot(..)
                        | crate::Navigation::OpenTab(..)
                )
            )
            && self.prompt.is_none()
            && self.palette.is_none()
            && self.quick_open.is_none()
            && !egui::Popup::is_any_open(ctx)
            && !ctx.input(|i| i.pointer.any_down() || i.pointer.any_released())
        {
            self.settings_visit.focus = ctx
                .memory(|m| m.focused())
                .and_then(|widget| self.tab_focus_owner(widget))
                .map(|widget| ReturnFocus {
                    page: self.page,
                    workspace: self.workspace.clone(),
                    tab: self.front_tab().map(crate::tabs::Tab::key),
                    widget,
                });
        }
    }

    pub(crate) fn open_settings(&mut self, ctx: &egui::Context, target: Option<Pane>) {
        let entering = self.page != Page::Settings;
        if entering {
            self.settings_visit.from = self.page;
            self.settings_visit.returning = Restore::Idle;
            self.switcher = None;
            self.page = Page::Settings;
        }
        // A new visit mounts General. Reopening in place keeps the selected
        // section and the original return destination, including a task draft.
        if entering || target.is_some() {
            self.settings_pane = target.unwrap_or_default();
            self.leave_project_page(ctx);
            self.settings_sub = None;
            self.plugins.close_page();
            self.settings_target = None;
            self.rebinding = None;
        }
        self.settings_search.clear();
        self.settings_visit.search = false;
        self.settings_visit.composing = false;
        self.settings_visit.confirm_escape = None;
        if entering || target.is_some() {
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id)
                }
            });
        }
        ctx.request_repaint();
    }

    /// Opens a page at one of its settings, as a result of the settings' own search does.
    pub(crate) fn open_setting(&mut self, ctx: &egui::Context, pane: Pane, setting: &str) {
        self.open_settings(ctx, Some(pane));
        self.settings_sub = super::general::destination(pane, setting);
        self.settings_target = Some((setting.to_owned(), None));
    }

    /// The same on a project's page.
    pub(crate) fn open_project_setting(
        &mut self,
        ctx: &egui::Context,
        project: crate::Project,
        setting: &str,
    ) {
        self.open_settings(ctx, None);
        self.settings_sub = None;
        self.open_project_page(ctx, project);
        self.settings_target = Some((setting.to_owned(), None));
    }

    pub(crate) fn close_settings(&mut self, ctx: &egui::Context) {
        if self.page != Page::Settings {
            return;
        }
        self.page = std::mem::take(&mut self.settings_visit.from);
        self.settings_visit.returning = Restore::Ready;
        self.settings_visit.confirm_escape = None;
        self.settings_visit.search = false;
        self.rebinding = None;
        self.settings_target = None;
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id)
            }
        });
        ctx.request_repaint();
    }

    pub(crate) fn find_settings(&mut self) {
        self.settings_visit.search = true;
    }

    pub(super) fn settings_escape(&mut self, ui: &egui::Ui) {
        let shortcuts = self.settings_pane == Pane::Shortcuts && self.settings_project.is_none();
        if !shortcuts {
            self.settings_visit.confirm_escape = None;
        }
        // Escape in a field of the page is for that field.
        let nav = PanelState::load(ui.ctx(), egui::Id::new("settings-navigation"));
        let elsewhere = nav.is_some_and(|nav| focus::elsewhere(ui.ctx(), nav.rect));
        let field = elsewhere && focus::in_field(ui.ctx());
        let covered = field
            || self.rebinding.is_some()
            || self.form.is_some()
            || self.prompt.is_some()
            || self.palette.is_some()
            || self.quick_open.is_some()
            || egui::Popup::is_any_open(ui.ctx())
            || ui.ctx().memory(|m| m.top_modal_layer().is_some());
        // Commit and Disabled can arrive while a popup owns the keyboard.
        // Always update composition state, but leave the popup's keys intact.
        let composing =
            crate::controls::ime_navigation(ui, &mut self.settings_visit.composing, !covered);
        if covered || composing || !ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            return;
        }
        if !self.settings_search.is_empty() {
            self.settings_search.clear();
            self.find_settings();
            self.settings_visit.confirm_escape = None;
            return;
        }
        if shortcuts
            && self
                .settings_visit
                .confirm_escape
                .is_none_or(|until| Instant::now() > until)
        {
            self.settings_visit.confirm_escape = Some(Instant::now() + Duration::from_millis(2200));
            crate::toast::info(ui.ctx(), "Press ESC again to exit settings");
            return;
        }
        self.close_settings(ui.ctx());
    }

    pub(super) fn settings_search_field(&mut self, ui: &mut egui::Ui, width: f32) {
        let mut out = egui::TextEdit::singleline(&mut self.settings_search)
            .id_salt("settings-search-field")
            .hint_text("Search settings")
            .desired_width(width)
            .show(ui);
        out.response = super::named(out.response, "Search settings");
        crate::controls::keep_ime_focus(&out.response, self.settings_visit.composing);
        if std::mem::take(&mut self.settings_visit.search) {
            use egui::text::{CCursor, CCursorRange};
            out.response.request_focus();
            out.state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(0),
                CCursor::new(self.settings_search.chars().count()),
            )));
            out.state.store(ui.ctx(), out.response.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Tab, navigation::Navigation, shortcuts::Command};
    use egui_kittest::{Harness, kittest::Queryable};
    use std::io;

    fn window(root: &std::path::Path, with_folder: bool) -> io::Result<Harness<'static, Desktop>> {
        let store = ruca_workspace::Store::new(root.join("profile"));
        if with_folder {
            let project = root.join("example");
            std::fs::create_dir(&project)?;
            std::fs::write(project.join("notes"), "original")?;
            store.add(&project)?;
        }
        let mut h = Harness::builder()
            .with_size(egui::vec2(1370.0, 820.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), Desktop::new(store)?);
        crate::configure_style(&h.ctx);
        h.run_steps(3);
        Ok(h)
    }

    fn settings(h: &mut Harness<'_, Desktop>) {
        if cfg!(target_os = "macos") {
            h.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
        } else {
            let ctx = h.ctx.clone();
            h.state_mut().run_command(&ctx, Command::Settings);
        }
        h.run_steps(3);
        assert_eq!(h.state().page, Page::Settings);
    }

    #[test]
    fn opening_and_reopening_settings_preserves_the_original_page_and_clears_search()
    -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = window(temp.path(), true)?;
        h.get_by_label("Tasks").click();
        h.run_steps(3);
        h.get_by_label("Account").click();
        h.run_steps(3);
        h.get_by_label("Settings").click();
        h.run_steps(3);
        assert_eq!(h.state().page, Page::Settings);
        h.get_by_label("Back to app");
        h.get_by_label("Account");
        h.get_by_label("Appearance").click();
        h.run_steps(3);
        h.state_mut().settings_search = "theme".into();
        h.run_steps(2);
        settings(&mut h);
        assert!(h.state().settings_search.is_empty());
        assert_eq!(h.state().settings_pane, Pane::Appearance);
        h.get_by_label("Close settings").click();
        h.run_steps(3);
        assert_eq!(h.state().page, Page::Tasks);
        settings(&mut h);
        assert_eq!(h.state().settings_pane, Pane::General);
        h.get_by_label("Back to app").click();
        h.run_steps(3);
        assert_eq!(h.state().page, Page::Tasks);
        for page in [Page::Skills, Page::Artifacts, Page::Automations] {
            h.state_mut().page = page;
            h.run_steps(2);
            settings(&mut h);
            h.key_press(Key::Escape);
            h.run_steps(3);
            assert_eq!(h.state().page, page);
        }
        Ok(())
    }

    #[test]
    fn settings_has_its_own_find_and_esc_stack_even_without_a_workspace() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = window(temp.path(), false)?;
        settings(&mut h);
        h.state_mut().settings_search = "원래 값".into();
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run_steps(2);
        h.input_mut().events.push(egui::Event::Text("keys".into()));
        h.run_steps(2);
        assert_eq!(h.state().settings_search, "keys");
        assert!(h.state().find.is_none());
        h.key_press(Key::Escape);
        h.run_steps(2);
        assert_eq!(h.state().page, Page::Settings);
        assert!(h.state().settings_search.is_empty());
        h.get_by_label("Shortcuts").click();
        h.run_steps(3);
        // In a field of the page it is that field's.
        let fields = h.get_all_by_role(egui::accesskit::Role::TextInput);
        fields
            .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
            .unwrap()
            .focus();
        h.run_steps(2);
        h.key_press(Key::Escape);
        h.run_steps(3);
        let again = "Press ESC again to exit settings";
        assert!(h.query_by_label(again).is_none());
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert_eq!(h.state().page, Page::Settings);
        h.get_by_label(again);
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert_eq!(h.state().page, Page::Workbench);
        assert!(h.state().benches.is_empty());
        Ok(())
    }

    #[test]
    fn the_workspaces_rail_exits_settings_and_resumes_typing_in_the_same_file() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = window(temp.path(), true)?;
        h.state_mut().sidebar_open = false;
        h.state_mut().right_sidebar_open = false;
        h.state_mut().next = Some(Navigation::File("notes".into()));
        h.run_steps(4);
        h.get_by_role(egui::accesskit::Role::MultilineTextInput)
            .focus();
        h.run_steps(3);
        let field = h.ctx.memory(|m| m.focused()).unwrap();
        h.input_mut().events.push(egui::Event::Text("first".into()));
        h.run_steps(3);
        for _ in 0..2 {
            h.get_by_label("Account").click();
            h.run_steps(3);
            h.get_by_role_and_label(egui::accesskit::Role::Button, "Settings")
                .click();
            h.run_steps(3);
            assert_eq!(h.state().page, Page::Settings);
        }
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Workspaces")
            .click();
        h.run_steps(4);
        assert_eq!(h.state().page, Page::Workbench);
        assert!(h.state().sidebar_open);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(field));
        h.input_mut().events.push(egui::Event::Text("again".into()));
        h.run_steps(2);
        assert!(
            h.state().explorer.as_ref().unwrap().documents[0]
                .text
                .contains("firstagain")
        );
        // Workspaces from a settings visit that began on Tasks still goes
        // straight to the chosen destination, with no stale return view.
        h.get_by_label("Tasks").click();
        h.run_steps(3);
        settings(&mut h);
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Workspaces")
            .click();
        h.run_steps(3);
        assert_eq!(h.state().page, Page::Workbench);
        settings(&mut h);
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert_eq!(h.state().page, Page::Workbench);
        Ok(())
    }

    #[test]
    fn ime_completion_behind_a_popup_releases_settings_navigation() -> io::Result<()> {
        for ending in [
            egui::ImeEvent::Disabled,
            egui::ImeEvent::Commit("한".into()),
        ] {
            let temp = tempfile::tempdir()?;
            let mut h = window(temp.path(), true)?;
            settings(&mut h);
            h.key_press_modifiers(Modifiers::COMMAND, Key::F);
            h.run_steps(2);
            h.input_mut().events.extend([
                egui::Event::Ime(egui::ImeEvent::Enabled),
                egui::Event::Ime(egui::ImeEvent::Preedit("한".into())),
            ]);
            h.run_steps(2);
            assert!(h.state().settings_visit.composing);
            h.get_by_label("Account").click();
            h.run_steps(3);
            assert!(egui::Popup::is_any_open(&h.ctx));
            h.input_mut().events.push(egui::Event::Ime(ending));
            h.run_steps(2);
            assert!(!h.state().settings_visit.composing);
            assert_eq!(h.state().page, Page::Settings);
            egui::Popup::close_all(&h.ctx);
            h.run_steps(2);
            h.key_press(Key::Escape);
            h.run_steps(2);
            assert!(h.state().settings_search.is_empty());
            assert_eq!(h.state().page, Page::Settings);
            h.key_press(Key::Escape);
            h.run_steps(3);
            assert_eq!(h.state().page, Page::Workbench);
        }
        Ok(())
    }

    #[test]
    fn settings_round_trip_keeps_split_tabs_dirty_text_and_editor_focus() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = window(temp.path(), true)?;
        h.state_mut().next = Some(Navigation::File("notes".into()));
        h.run_steps(3);
        let path = h.state().workspace.clone().unwrap();
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        tabs.reveal(Tab::Chat);
        tabs.reveal(Tab::Browser);
        tabs.reveal(Tab::File("notes".into()));
        let file = tabs.front;
        tabs.move_to_group(file, true, false, false);
        tabs.focus(file);
        h.run_steps(3);
        let input = egui::accesskit::Role::MultilineTextInput;
        h.get_all_by_role(input)
            .max_by(|a, b| a.rect().left().total_cmp(&b.rect().left()))
            .unwrap()
            .focus();
        h.run_steps(3);
        h.input_mut().events.push(egui::Event::Text("표시".into()));
        h.run_steps(2);
        assert!(h.state().has_edits());
        let id = h.ctx.memory(|m| m.focused()).unwrap();
        let layout = |app: &Desktop| {
            let tabs = &app.benches[&path];
            (
                tabs.list.iter().map(Tab::key).collect::<Vec<_>>(),
                tabs.front,
                tabs.group_fronts(),
                tabs.pinned,
            )
        };
        let original = layout(h.state());
        assert!(original.2.is_some());
        settings(&mut h);
        let ctx = h.ctx.clone();
        for action in [
            Command::NewBrowser,
            Command::NewTerminal,
            Command::CloseTab,
            Command::CloseAllTabs,
            Command::PreviousTab,
            Command::SelectTab(1),
            Command::ReopenClosedTab,
        ] {
            h.state_mut().run_command(&ctx, action);
        }
        h.key_press_modifiers(Modifiers::COMMAND, Key::W);
        h.key_press_modifiers(Modifiers::COMMAND, Key::T);
        h.run_steps(3);
        assert_eq!(layout(h.state()), original);
        assert!(h.state().has_edits());
        assert!(h.query_by_label("Unsaved Changes").is_none());
        h.get_by_label("Back to app").click();
        h.run_steps(3);
        assert_eq!(h.state().page, Page::Workbench);
        assert_eq!(layout(h.state()), original);
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(id));
        h.input_mut().events.push(egui::Event::Text("복귀".into()));
        h.run_steps(2);
        let doc = &h.state().explorer.as_ref().unwrap().documents[0];
        assert!(doc.text.contains("표시복귀"), "{:?}", doc.text);
        Ok(())
    }
}

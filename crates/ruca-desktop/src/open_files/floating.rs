//! Documents opened by the OS outside any project. Holding a single file for
//! editing must not register its parent or offer a terminal or an agent there.
mod table;
use super::*;
use crate::{
    controls,
    document::Document,
    unsaved_files::{FloatingDraft, Keeper},
};
use cap_std::fs::Dir;
use std::time::Instant;

#[derive(Default)]
pub(crate) struct Floating {
    files: Vec<File>,
    current: usize,
    front: bool,
    layer: Option<egui::LayerId>,
    bring_forward: bool,
    save_requested: bool,
    close_requested: bool,
    close_all: bool,
    close: Option<usize>,
    /// A quit, restart or update held until every external document has an answer.
    resume: Option<Box<Navigation>>,
}

pub(crate) struct File {
    folder: PathBuf,
    path: PathBuf,
    root: Dir,
    doc: Document,
    preview: bool,
    delimiter: Option<u8>,
    table: Option<table::Table>,
    find: Option<crate::find::Find>,
    cache: egui_commonmark::CommonMarkCache,
    draft: FloatingDraft,
    problem: Option<String>,
}

pub(crate) enum Ready {
    Navigate(Box<Navigation>),
    Floating(Box<File>),
}

impl File {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let unsafe_path = || {
            io::Error::other("Choose a regular Markdown, CSV or TSV document outside the project.")
        };
        let full = ruca_workspace::canonical_path(path)?;
        let folder = full.parent().ok_or_else(unsafe_path)?.to_owned();
        let name = PathBuf::from(full.file_name().ok_or_else(unsafe_path)?);
        let ext = name
            .extension()
            .and_then(OsStr::to_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let markdown = matches!(ext.as_str(), "md" | "markdown" | "mdx");
        if (!markdown && !matches!(ext.as_str(), "csv" | "tsv"))
            || !path.symlink_metadata()?.is_file()
            || crate::unsaved_files::secret(&full)
            || !full.is_file()
        {
            return Err(unsafe_path());
        }
        let root = Dir::open_ambient_dir(&folder, cap_std::ambient_authority())?;
        let doc = Document::open(&root, name)?;
        Ok(Self {
            folder,
            path: full,
            root,
            doc,
            preview: true,
            delimiter: match ext.as_str() {
                "tsv" => Some(b'\t'),
                "csv" => Some(b','),
                _ => None,
            },
            table: None,
            find: None,
            cache: Default::default(),
            draft: Default::default(),
            problem: None,
        })
    }

    fn editor(&self) -> egui::Id {
        egui::Id::new(("floating-file", &self.path))
    }

    fn open_find(&mut self) {
        self.preview = false;
        self.table = None;
        self.find.get_or_insert_default().focus = Some(false);
    }

    fn search(&mut self, ui: &mut egui::Ui) -> Option<std::ops::Range<usize>> {
        use crate::find::{self, Step};
        let id = self.editor().with("find");
        let search = self.find.as_mut()?;
        if search.focus.take().is_some() {
            find::enter(ui.ctx(), id, &search.query);
        }
        let before = search.asked();
        let counts = |search: &find::Find| {
            let Some(pattern) = search.pattern().ok() else {
                return vec![];
            };
            if search.query.is_empty() || search.line().is_some() {
                return vec![];
            }
            search
                .matches(&pattern, &self.doc.text)
                .take(2000)
                .map(|m| m.range())
                .collect::<Vec<_>>()
        };
        let hits = counts(search);
        let (field, mut step) = ui
            .horizontal_wrapped(|ui| {
                search.row(ui, id, "Find in document", |search| {
                    if search.query.is_empty() {
                        return String::new();
                    }
                    if let Some(line) = search.line() {
                        return format!("Line {line}");
                    }
                    if search.pattern().is_err() {
                        return "Invalid".into();
                    }
                    let total = if hits.len() == 2000 {
                        "2000+".into()
                    } else {
                        hits.len().to_string()
                    };
                    search.current(&hits).map_or_else(
                        || format!("{total} found"),
                        |at| format!("{} of {total}", at + 1),
                    )
                })
            })
            .inner;
        if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            step = Some(if ui.input(|i| i.modifiers.shift) {
                Step::Previous
            } else {
                Step::Next
            });
            field.request_focus();
        }
        if step == Some(Step::Close)
            || (field.has_focus()
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)))
        {
            self.find = None;
            return None;
        }
        let changed = before != search.asked();
        if !changed && step.is_none() {
            return None;
        }
        if let Some(line) = search.line() {
            let at = find::line_start(&self.doc.text, line);
            return Some(at..at);
        }
        let hits = if changed {
            search.cursor = 0..0;
            counts(search)
        } else {
            hits
        };
        search.step(&hits, step != Some(Step::Previous))
    }

    fn save(&mut self) -> bool {
        match self
            .doc
            .save_prepared(&self.root, &self.folder, false, None, None)
        {
            Ok(()) => {
                self.problem = None;
                true
            }
            Err(e) => {
                self.problem = Some(format!(
                    "Could not save the file. Copy your edits before reopening it. {e}"
                ));
                false
            }
        }
    }
}

impl Floating {
    pub(super) fn open(&mut self, mut file: File, keeper: &mut Keeper) -> io::Result<()> {
        self.front = true;
        self.bring_forward = true;
        self.close_all = false;
        self.close_requested = false;
        if let Some(i) = self.files.iter().position(|f| f.path == file.path) {
            self.current = i;
            return Ok(());
        }
        file.doc = keeper.restore_floating(&file.folder, &file.root, file.doc, &mut file.draft)?;
        file.preview &= !file.doc.dirty();
        self.files.push(file);
        self.current = self.files.len() - 1;
        Ok(())
    }

    /// Include background tabs and request the earliest pending repaint.
    pub(crate) fn sync_drafts(
        &mut self,
        keeper: &mut Keeper,
        now: Instant,
        exiting: bool,
    ) -> Option<Instant> {
        self.files
            .iter_mut()
            .filter_map(|file| {
                keeper.keep_floating(&file.folder, &mut file.doc, &mut file.draft, now, exiting)
            })
            .min()
    }

    /// Do not let a shortcut aimed at this document save or close a tab underneath it.
    pub(crate) fn shortcuts(&mut self, ctx: &egui::Context, chords: &crate::shortcuts::Chords) {
        use crate::shortcuts::{self, Command};
        if self.files.is_empty()
            || self.needs_answer()
            || ctx.memory(|m| m.top_modal_layer().is_some())
        {
            return;
        }
        let press = ctx.input(|input| {
            input
                .pointer
                .any_pressed()
                .then(|| input.pointer.interact_pos())
                .flatten()
        });
        if let Some(pos) = press {
            self.front = self.layer.is_some() && ctx.layer_id_at(pos) == self.layer;
        } else if !self.bring_forward
            && let Some(layer) = self.layer
            && let Some(focused) = ctx.memory(|m| m.focused())
            && let Some(response) = ctx.read_response(focused)
        {
            // Keyboard focus can move independently of the pointer.
            self.front = response.layer_id == layer;
        }
        if !self.front {
            return;
        }
        if shortcuts::take(ctx, egui::Modifiers::COMMAND, egui::Key::S) > 0 {
            self.save_requested = true;
        }
        for command in [
            Command::Find,
            Command::CloseAllTabs,
            Command::CloseTab,
            Command::NextTab,
            Command::PreviousTab,
        ] {
            if shortcuts::document_key(ctx, chords, command) {
                self.command(command);
            }
        }
    }

    pub(crate) fn command(&mut self, command: crate::shortcuts::Command) -> bool {
        use crate::shortcuts::Command;
        if !self.front || self.files.is_empty() || self.needs_answer() {
            return false;
        }
        match command {
            Command::CloseAllTabs => {
                self.close_all = true;
                self.close_requested = true;
            }
            Command::NextTab | Command::PreviousTab => {
                let count = self.files.len();
                let delta = if command == Command::NextTab {
                    1
                } else {
                    count - 1
                };
                self.current = (self.current + delta) % count;
                self.bring_forward = true;
            }
            Command::CloseTab => self.close_requested = true,
            Command::Find => self.files[self.current].open_find(),
            _ => return false,
        }
        true
    }

    pub(crate) fn needs_answer(&self) -> bool {
        self.close.is_some()
    }

    pub(crate) fn dirty(&self) -> bool {
        self.files.iter().any(|file| file.doc.dirty())
    }

    pub(crate) fn before_quit(&mut self, next: &mut Option<Navigation>) -> bool {
        if self.close.is_none() && self.dirty() {
            self.close = self.files.iter().position(|f| f.doc.dirty());
        }
        if let Some(at) = self.close {
            self.current = at;
            if self.resume.is_none() {
                self.resume = Some(Box::new(next.take().unwrap_or(Navigation::Close)));
            }
            return true;
        }
        false
    }

    fn forget(&mut self, at: usize, keeper: &mut Keeper) {
        let file = self.files.remove(at);
        keeper.close_floating(file.draft);
        self.current = self.current.min(self.files.len().saturating_sub(1));
        if self.files.is_empty() {
            self.front = false;
            self.layer = None;
            self.close_all = false;
        } else if self.close_all {
            self.close_requested = true;
        }
        self.close = None;
    }

    pub(crate) fn show(
        &mut self,
        ctx: &egui::Context,
        keeper: &mut Keeper,
        next: &mut Option<Navigation>,
    ) {
        if self.files.is_empty() {
            return;
        }
        let mut close = std::mem::take(&mut self.close_requested);
        let mut save = std::mem::take(&mut self.save_requested);
        if std::mem::take(&mut self.bring_forward) {
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
                m.stop_text_input();
            });
            if let Some(layer) = self.layer {
                ctx.move_to_top(layer);
            }
        }
        let mut visible = true;
        let area = ctx.screen_rect();
        egui::Window::new("Floating workspace")
            .id(egui::Id::new("floating-documents"))
            .default_size(egui::vec2(700., 520.).min(area.size() * 0.8))
            .min_size(egui::vec2(230., 130.))
            .collapsible(false)
            .open(&mut visible)
            .show(ctx, |ui| {
                self.layer = Some(ui.layer_id());
                if self.close.is_some() {
                    ui.disable();
                }
                egui::ScrollArea::horizontal()
                    .id_salt("floating-tabs")
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            for (index, file) in self.files.iter().enumerate() {
                                let name = file.doc.path.display().to_string();
                                let text = if file.doc.dirty() {
                                    format!("{name} •")
                                } else {
                                    name
                                };
                                if ui
                                    .selectable_label(self.current == index, text)
                                    .on_hover_text(file.path.display().to_string())
                                    .clicked()
                                {
                                    self.current = index;
                                }
                            }
                        });
                    });
                let file = &mut self.files[self.current];
                ui.add(egui::Label::new(file.path.display().to_string()).truncate())
                    .on_hover_text(file.path.display().to_string());
                ui.horizontal_wrapped(|ui| {
                    let preview = if file.delimiter.is_some() {
                        "Table"
                    } else {
                        "Preview"
                    };
                    if ui
                        .selectable_value(&mut file.preview, false, "Edit")
                        .clicked()
                    {
                        file.table = None;
                        ui.memory_mut(|m| m.request_focus(file.editor()));
                    }
                    if ui
                        .selectable_value(&mut file.preview, true, preview)
                        .clicked()
                    {
                        file.find = None;
                    }
                    if ui.button("Find…").clicked() {
                        file.open_find();
                    }
                    save |= controls::primary_button(ui, file.doc.dirty(), "Save file").clicked();
                    close |= ui.button("Close file").clicked();
                });
                if let Some(error) = &file.problem {
                    ui.colored_label(crate::theme::palette(ctx).destructive, error);
                }
                ui.separator();
                if file.preview
                    && let Some(delimiter) = file.delimiter
                {
                    ui.push_id(("table", &file.path), |ui| {
                        file.table
                            .get_or_insert_with(|| {
                                table::Table::load(ctx, &file.doc.text, delimiter)
                            })
                            .show(ui);
                    });
                    return;
                }
                let editor = file.editor();
                let reveal = file.search(ui);
                egui::ScrollArea::vertical()
                    .id_salt(("floating-body", &file.path))
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if file.preview {
                            crate::markdown::text(ui, &mut file.cache, &file.doc.text);
                        } else {
                            let mut output = egui::TextEdit::multiline(&mut file.doc.text)
                                .id(editor)
                                .desired_width(f32::INFINITY)
                                .desired_rows(12)
                                .font(egui::TextStyle::Monospace)
                                .show(ui);
                            if let Some(range) =
                                reveal.filter(|r| file.doc.text.get(r.clone()).is_some())
                            {
                                use egui::text::{CCursor, CCursorRange};
                                let start = file.doc.text[..range.start].chars().count();
                                let from = CCursor::new(start);
                                let to = CCursor::new(start + file.doc.text[range].chars().count());
                                output
                                    .state
                                    .cursor
                                    .set_char_range(Some(CCursorRange::two(from, to)));
                                output.state.store(ui.ctx(), editor);
                                let at = output
                                    .galley
                                    .pos_from_cursor(from)
                                    .translate(output.galley_pos.to_vec2());
                                ui.scroll_to_rect(at, Some(egui::Align::Center));
                                ui.ctx().request_repaint();
                            }
                        }
                    });
            });
        if save && self.close.is_none() && self.files[self.current].doc.dirty() {
            self.files[self.current].save();
        }
        if (!visible || close) && self.close.is_none() {
            if self.files[self.current].doc.dirty() {
                self.close = Some(self.current);
            } else {
                self.forget(self.current, keeper);
            }
            ctx.request_repaint();
        }
        let Some(at) = self.close else { return };
        let file = &mut self.files[at];
        let mut drop_file = false;
        let mut cancel = false;
        let modal = egui::Modal::new("close-floating-file".into())
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 420.);
                ui.heading("Save changes before closing?");
                ui.label(file.path.display().to_string());
                if let Some(error) = &file.problem {
                    ui.colored_label(crate::theme::palette(ctx).destructive, error);
                }
                ui.horizontal_wrapped(|ui| {
                    let keep = controls::ghost_button(ui, true, "Cancel");
                    if ui.memory(|m| m.focused().is_none()) {
                        keep.request_focus();
                    }
                    cancel = keep.clicked();
                    drop_file = controls::destructive_button(ui, true, "Discard changes").clicked();
                    if controls::primary_button(ui, true, "Save").clicked() {
                        drop_file = file.save();
                        cancel = !drop_file;
                    }
                });
            });
        if cancel || modal.should_close() {
            self.close = None;
            self.resume = None;
            self.close_all = false;
        } else if drop_file {
            self.forget(at, keeper);
            if let Some(held) = self.resume.take() {
                *next = Some(*held);
            }
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn a_recovered_draft_does_not_overwrite_new_disk_contents() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let profile = ruca_sessions::owner_directory(
            &ruca_workspace::canonical_path(tmp.path())?.join("profile"),
        )?;
        let path = tmp.path().join("plan.md");
        fs::write(&path, "# Original\n")?;
        {
            let mut keeper = Keeper::new(&profile);
            let mut file = File::open(&path)?;
            file.doc.text.push_str("내 초안\n");
            keeper.keep_floating(
                &file.folder,
                &mut file.doc,
                &mut file.draft,
                Instant::now(),
                true,
            );
        }
        fs::write(&path, "# Another edit\n")?;
        let mut keeper = Keeper::new(&profile);
        let mut floating = Floating::default();
        floating.open(File::open(&path)?, &mut keeper)?;
        let file = &mut floating.files[0];
        assert!(file.doc.dirty() && !file.preview);
        assert!(file.doc.text.contains("내 초안"));
        assert!(!file.save());
        assert_eq!(fs::read_to_string(path)?, "# Another edit\n");
        assert!(file.doc.text.contains("내 초안"));
        Ok(())
    }

    #[test]
    fn exit_flushes_pending_and_last_frame_edits_even_without_an_active_workspace() -> io::Result<()>
    {
        let tmp = tempfile::tempdir()?;
        let mut h = crate::tests::window(tmp.path())?;
        let app = h.state_mut();
        app.leave_files();
        let profile = app.store.profile_dir().to_owned();
        let paths = [tmp.path().join("plan.md"), tmp.path().join("table.csv")];
        for path in &paths {
            fs::write(path, "original")?;
            app.floating
                .open(File::open(path)?, &mut app.unsaved_files)?;
        }
        app.floating.files[0].doc.text = "draft".into();
        let now = Instant::now();
        assert!(
            app.floating
                .sync_drafts(&mut app.unsaved_files, now, false)
                .is_some()
        );
        // No later frame sees these changes. The exit callback still must.
        app.floating.files[0].doc.text.push_str(" updated");
        app.floating.files[1].doc.text = "last,edit".into();
        app.finish_unsaved_files();
        drop(h);

        let mut keeper = Keeper::new(&profile);
        let mut restored = Floating::default();
        for (path, expected) in paths.iter().zip(["draft updated", "last,edit"]) {
            restored.open(File::open(path)?, &mut keeper)?;
            let file = &restored.files[restored.current];
            assert_eq!(file.doc.text, expected);
            assert!(file.doc.dirty());
            assert_eq!(fs::read_to_string(path)?, "original");
        }
        // Opening a recovered draft alone does not schedule another write.
        assert_eq!(
            restored.sync_drafts(&mut keeper, Instant::now(), false),
            None
        );
        Ok(())
    }

    struct State {
        floating: Floating,
        keeper: Keeper,
        next: Option<Navigation>,
    }

    fn press(h: &mut Harness<'_, State>, label: &str) {
        let pos = h.get_by_label(label).rect().center();
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            h.step();
        }
        h.run_steps(3);
    }

    #[test]
    fn shortcuts_stay_with_the_floating_file_in_table_and_edit_modes() -> io::Result<()> {
        use egui::{Key, Modifiers};
        let tmp = tempfile::tempdir()?;
        let mut h = crate::tests::window(tmp.path())?;
        let ctx = h.ctx.clone();
        let workspace = h.state().workspace.clone().unwrap();
        h.state_mut()
            .open_document_in_group("notes".into(), false, false, false);
        h.run_steps(3);
        let tabs = h.state().benches[&workspace].list.len();
        h.state_mut().explorer.as_mut().unwrap().documents[0]
            .text
            .push('!');
        let file = tmp.path().join("loose.csv");
        fs::write(&file, "City,Count\nSeoul,400\n")?;
        h.state_mut().open_file(&ctx, file.clone());
        crate::job::calm::settle(&mut h);
        h.run_steps(4);
        h.get_by_label("Table");
        h.key_press_modifiers(Modifiers::COMMAND, Key::S);
        h.run_steps(4);
        assert_eq!(fs::read_to_string(workspace.join("notes"))?, "local-only");
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run_steps(3);
        h.get_by_label("Find in document");
        h.input_mut().events.push(egui::Event::Text("Seoul".into()));
        h.run_steps(3);
        let loose = &h.state().floating.files[0];
        assert_eq!(loose.find.as_ref().unwrap().cursor, 11..16);
        h.state_mut().floating.files[0]
            .doc
            .text
            .push_str("Busan,70\n");
        h.key_press_modifiers(Modifiers::COMMAND, Key::S);
        h.run_steps(3);
        assert!(fs::read_to_string(&file)?.contains("Busan,70"));
        h.key_press_modifiers(Modifiers::COMMAND, Key::W);
        h.run_steps(4);
        assert!(h.state().floating.files.is_empty());
        assert_eq!(h.state().benches[&workspace].list.len(), tabs);
        assert!(h.state().explorer.as_ref().unwrap().documents[0].dirty());
        assert_eq!(fs::read_to_string(workspace.join("notes"))?, "local-only");
        Ok(())
    }

    #[test]
    fn restart_waits_for_each_document_and_cancel_releases_it() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut keeper = Keeper::new(&tmp.path().join("profile"));
        let mut floating = Floating::default();
        for name in ["one.csv", "two.tsv"] {
            let file = tmp.path().join(name);
            fs::write(&file, "old")?;
            floating.open(File::open(&file)?, &mut keeper)?;
            floating.files[floating.current]
                .doc
                .text
                .push_str(" updated");
        }
        let mut h = Harness::builder()
            .with_size(egui::vec2(1000., 760.))
            .build_state(
                |ctx, state: &mut State| {
                    state.floating.show(ctx, &mut state.keeper, &mut state.next);
                    if state.next.is_some() {
                        state.floating.before_quit(&mut state.next);
                    }
                },
                State {
                    floating,
                    keeper,
                    next: Some(Navigation::Restart),
                },
            );
        h.run_steps(5);
        h.get_by_label("Save changes before closing?");
        assert!(h.state().next.is_none());
        press(&mut h, "Save");
        assert_eq!(
            fs::read_to_string(tmp.path().join("one.csv"))?,
            "old updated"
        );
        assert!(h.state().next.is_none());
        assert_eq!(h.state().floating.files.len(), 1);
        press(&mut h, "Cancel");
        assert!(h.state().next.is_none() && h.state().floating.resume.is_none());
        assert!(h.state().floating.dirty());
        h.state_mut().next = Some(Navigation::Restart);
        h.run_steps(5);
        press(&mut h, "Discard changes");
        assert!(matches!(h.state().next, Some(Navigation::Restart)));
        assert!(h.state().floating.files.is_empty());
        assert_eq!(fs::read_to_string(tmp.path().join("two.tsv"))?, "old");
        Ok(())
    }

    #[test]
    fn close_all_from_a_table_leaves_the_tabs_beneath_it_open() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        let ctx = h.ctx.clone();
        let workspace = h.state().workspace.clone().unwrap();
        let before = h.state().benches[&workspace].list.len();
        for name in ["plan.md", "report.csv"] {
            let path = root.path().join(name);
            fs::write(&path, "Work,Stage\nTable,Active")?;
            h.state_mut().open_file(&ctx, path);
            crate::job::calm::settle(&mut h);
        }
        h.run_steps(4);
        assert_eq!(h.state().floating.files.len(), 2);
        h.key_press_modifiers(
            egui::Modifiers::COMMAND | egui::Modifiers::ALT,
            egui::Key::W,
        );
        h.run_steps(6);
        assert!(h.state().floating.files.is_empty());
        assert_eq!(h.state().benches[&workspace].list.len(), before);
        Ok(())
    }
}

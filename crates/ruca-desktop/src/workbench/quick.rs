//! Tab-strip quick commands always have a launch target of their own.
//! Only a pane's context menu inserts into an existing session.
use super::*;
use crate::state::QuickCommand;

#[cfg(test)]
mod tests;

pub(super) struct Button {
    command: Option<QuickCommand>,
    width: f32,
}

/// Whether the strip of this group has a menu of them. The second has it only for commands to
/// run; in the first one they can be added, too.
pub(super) fn offered(app: &Desktop, second: bool) -> bool {
    !second || !actions(app).is_empty()
}

fn asked(workspace: &Path, second: bool) -> egui::Id {
    egui::Id::new(("quick-commands-key", workspace, second))
}

/// Opens or closes the menu in the strip of this group, as it is drawn next.
pub(super) fn toggle(ctx: &egui::Context, workspace: &Path, second: bool) {
    ctx.data_mut(|d| d.insert_temp(asked(workspace, second), true));
}

/// Does what [`toggle`] asked for, to the menu of `button`.
fn answer(button: &egui::Response, workspace: &Path, second: bool) {
    let ctx = &button.ctx;
    let id = asked(workspace, second);
    if ctx.data_mut(|d| d.remove_temp::<bool>(id)).is_none() {
        return;
    }
    let menu = egui::Popup::default_response_id(button);
    if egui::Popup::is_id_open(ctx, menu) {
        egui::Popup::close_id(ctx, menu);
    } else {
        // A terminal or a field would keep the keys from the menu.
        button.request_focus();
        egui::Popup::open_id(ctx, menu);
    }
}

fn actions(app: &Desktop) -> Vec<(usize, &QuickCommand)> {
    let project = app.project.as_ref().map(|p| p.path.to_string_lossy());
    let mut list: Vec<_> = app
        .settings
        .quick_commands
        .iter()
        .enumerate()
        .filter(|(_, cmd)| {
            !cmd.text.trim().is_empty()
                && cmd
                    .project
                    .as_deref()
                    .is_none_or(|p| Some(p) == project.as_deref())
        })
        .collect();
    list.sort_by_key(|(_, cmd)| cmd.project.is_none());
    list
}

fn verb(command: &QuickCommand) -> &'static str {
    if command.agent {
        "Review agent prompt"
    } else if command.append_enter {
        "Run quick command"
    } else {
        "Insert quick command"
    }
}

impl Button {
    pub(super) fn for_strip(app: &Desktop, ui: &Ui, workspace: &Path, second: bool) -> Self {
        let recent = app
            .benches
            .get(workspace)
            .and_then(|tabs| tabs.recent_quick[usize::from(second)].as_deref());
        let choices = actions(app);
        let Some((_, command)) = choices
            .iter()
            .find(|(_, c)| Some(*c) == recent)
            .or_else(|| choices.first())
        else {
            return Self {
                command: None,
                width: if second { 0. } else { 32. },
            };
        };
        let mut width = 50.0;
        if ui.available_width() > 480.0 {
            let label: String = command.name().chars().take(180).collect();
            let line =
                ui.painter()
                    .layout_no_wrap(label, egui::FontId::proportional(12.), Color32::WHITE);
            width += 6.0 + line.size().x.ceil().min(160.);
        }
        Self {
            command: Some((*command).clone()),
            width,
        }
    }

    pub(super) fn width(&self) -> f32 {
        self.width
    }

    pub(super) fn show(self, app: &mut Desktop, ui: &mut Ui, workspace: &Path, second: bool) {
        if self.width == 0. {
            return;
        }
        let (rect, _) = ui.allocate_exact_size(vec2(self.width, HEADER_HEIGHT), Sense::hover());
        let id = ui.id().with(("command-slot", workspace, second));
        let Some(command) = self.command else {
            let mut button = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(id)
                    .max_rect(rect)
                    .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
            );
            let label = "Pane Actions";
            let tip = shortcuts::shared_tip(ui.ctx(), label, Command::QuickCommands);
            let actions = controls::icon_button_tip(&mut button, Icon::Ellipsis, label, &tip);
            answer(&actions, workspace, second);
            egui::Popup::menu(&actions).show(|ui| {
                if controls::menu_item(ui, Icon::Plus, "Add command…").clicked() {
                    app.quick_edit = Some((None, QuickCommand::default()));
                    ui.close();
                }
            });
            return;
        };
        let p = theme::palette(ui.ctx());
        let rect = Rect::from_center_size(rect.center(), vec2(self.width - 2., 26.));
        let drop = rect.right() - 20.;
        let mut run_rect = rect;
        run_rect.max.x = drop;
        let mut menu_rect = rect;
        menu_rect.min.x = drop;
        let label = format!("{} · {}", verb(&command), command.name());
        let run = ui.interact(
            run_rect,
            id.with((
                "run",
                &command.text,
                &command.label,
                command.append_enter,
                command.agent,
            )),
            Sense::click(),
        );
        let menu = ui.interact(menu_rect, id.with("menu"), Sense::click());
        run.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), &label));
        menu.widget_info(|| {
            WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), "More quick commands")
        });
        let painter = ui.painter();
        for control in [&run, &menu] {
            if control.hovered() || control.has_focus() {
                painter.rect_filled(control.rect, 5, p.pill_hover());
            }
            if control.has_focus() {
                painter.rect_stroke(control.rect, 5, (1., p.ring), egui::StrokeKind::Inside);
            }
        }
        painter.rect_stroke(rect, 5, (1., p.border), egui::StrokeKind::Inside);
        painter.line_segment(
            [pos2(drop, rect.top()), pos2(drop, rect.bottom())],
            (1., p.border),
        );
        let play = pos2(rect.left() + 13., rect.center().y);
        icons::paint(
            painter,
            Rect::from_center_size(play, vec2(13., 13.)),
            Icon::Play,
            p.foreground,
        );
        icons::paint(
            painter,
            Rect::from_center_size(menu_rect.center(), vec2(12., 12.)),
            Icon::ChevronDown,
            p.muted_foreground,
        );
        if self.width > 50. {
            controls::text(
                ui,
                play + vec2(11., 0.),
                self.width - 52.,
                command.name(),
                egui::FontId::proportional(12.),
                p.foreground,
            );
        }
        if run
            .on_hover_text(format!("{}\n{}", label, command.text))
            .clicked()
        {
            app.quick_in_group(ui.ctx(), workspace, second, command);
        }
        let label = "More quick commands";
        let menu = menu.on_hover_text(shortcuts::shared_tip(
            ui.ctx(),
            label,
            Command::QuickCommands,
        ));
        let popup = egui::Popup::default_response_id(&menu);
        let opening = !egui::Popup::is_id_open(ui.ctx(), popup);
        answer(&menu, workspace, second);
        egui::Popup::menu(&menu)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| app.quick_commands_menu(ui, workspace, second, opening));
        let closed = !opening && !egui::Popup::is_id_open(ui.ctx(), popup);
        if closed && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            // Its search had the keyboard.
            menu.request_focus();
        }
    }
}

/// Orca's search in the menu, and the place of the command that the arrow keys chose.
#[derive(Clone, Default)]
struct Search {
    query: String,
    chosen: Option<usize>,
    composing: bool,
}

/// The commands the menu lists, each with its place in the settings.
struct Found<'a> {
    commands: Vec<(usize, &'a QuickCommand)>,
    /// The row that Enter runs. None without a search.
    row: Option<usize>,
    /// The arrow keys moved there just now.
    moved: bool,
    enter: bool,
}

impl Search {
    /// Draws the field over what it finds among `commands`.
    fn show<'a>(
        &mut self,
        ui: &mut Ui,
        opening: bool,
        mut commands: Vec<(usize, &'a QuickCommand)>,
        recent: Option<&QuickCommand>,
    ) -> Found<'a> {
        let id = ui.id().with("quick-search");
        let owns = opening || ui.memory(|m| m.has_focus(id));
        let composing = controls::ime_navigation(ui, &mut self.composing, owns);
        let owns = owns && !composing;
        let enter = owns && create_menu::take_enter(ui, opening);
        let take = |key| owns && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
        let (up, down) = (take(egui::Key::ArrowUp), take(egui::Key::ArrowDown));
        let field = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .id(id)
                .hint_text("Search quick commands...")
                .desired_width(f32::INFINITY),
        );
        controls::name(&field, "Search quick commands");
        controls::keep_ime_focus(&field, self.composing);
        if opening || ui.memory(|m| m.focused().is_none()) {
            field.request_focus();
        }
        if field.changed() {
            self.chosen = None;
        }
        commands.retain(|(_, command)| command.rank(&self.query).is_some());
        commands.sort_by_key(|(_, command)| (command.project.is_none(), command.rank(&self.query)));
        if commands.is_empty() {
            ui.weak("No commands match");
        }
        // The one the strip's button runs, until something is typed.
        let recent = recent.filter(|_| self.query.trim().is_empty());
        let chosen = commands.iter().position(|(at, _)| self.chosen == Some(*at));
        let usual = || commands.iter().position(|(_, c)| Some(*c) == recent);
        let mut row = chosen.or_else(usual).unwrap_or(0);
        let moved = (up || down) && !commands.is_empty();
        if moved {
            let step = if down { 1 } else { commands.len() - 1 };
            row = (row + step) % commands.len();
            self.chosen = Some(commands[row].0);
        }
        Found {
            commands,
            row: Some(row),
            moved,
            // What was typed or moved to with the same frame's keys has not been seen yet.
            enter: enter && !moved && !field.changed(),
        }
    }
}

impl Desktop {
    fn quick_commands_menu(&mut self, ui: &mut Ui, workspace: &Path, second: bool, opening: bool) {
        ui.set_width(288.0);
        let (mut run, mut edit, mut remove) = (None, None, None);
        let mut found = Found {
            commands: actions(self),
            row: None,
            moved: false,
            enter: false,
        };
        if found.commands.len() > 1 {
            let id = ui.id().with("search");
            let mut search = match opening {
                true => Search::default(),
                false => ui.data(|d| d.get_temp(id)).unwrap_or_default(),
            };
            let recent = (self.benches.get(workspace))
                .and_then(|tabs| tabs.recent_quick[usize::from(second)].as_deref());
            found = search.show(ui, opening, found.commands, recent);
            if let Some(row) = found.row.filter(|_| found.enter) {
                run = found.commands.get(row).map(|(_, c)| (*c).clone());
            }
            ui.data_mut(|d| d.insert_temp(id, search));
        }
        let mut heading = None;
        egui::ScrollArea::vertical()
            .max_height((ui.ctx().screen_rect().height() * 0.6).max(60.))
            .show(ui, |ui| {
                for (row, (at, command)) in found.commands.into_iter().enumerate() {
                    let local = command.project.is_some();
                    if heading != Some(local) {
                        ui.weak(if local { "Project" } else { "Global" });
                        heading = Some(local);
                    }
                    ui.push_id(at, |ui| {
                        ui.horizontal(|ui| {
                            let label = format!("{} · {}", verb(command), command.name());
                            if controls::small_icon_button_tip(
                                ui,
                                Icon::Play,
                                &label,
                                &command.text,
                            )
                            .clicked()
                            {
                                run = Some(command.clone());
                            }
                            let current = found.row == Some(row);
                            let text = egui::Button::new(command.name())
                                .selected(current)
                                .truncate();
                            let text = ui.add_sized(vec2(154., 24.), text);
                            if current && found.moved {
                                text.scroll_to_me(None);
                            }
                            if text.on_hover_text(&command.text).clicked() {
                                run = Some(command.clone());
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if controls::small_icon_button(ui, Icon::Trash2, "Delete").clicked()
                                {
                                    remove = Some(at);
                                }
                                if controls::small_icon_button(ui, Icon::Pencil, "Edit").clicked() {
                                    edit = Some(at);
                                }
                                let copy = format!("Copy {}", command.name());
                                if controls::small_icon_button(ui, Icon::Copy, &copy).clicked() {
                                    crate::toast::copy(ui.ctx(), command.text.clone(), "command");
                                }
                            });
                        });
                    });
                }
            });
        ui.separator();
        if controls::menu_item(ui, Icon::Plus, "Add command…").clicked() {
            self.quick_edit = Some((None, QuickCommand::default()));
            ui.close();
        }
        if let Some(command) = run {
            self.quick_in_group(ui.ctx(), workspace, second, command);
            ui.close();
        }
        if let Some(at) = edit {
            self.quick_edit = Some((Some(at), self.settings.quick_commands[at].clone()));
            ui.close();
        }
        if let Some(at) = remove {
            let command = self.settings.quick_commands[at].clone();
            self.error = None;
            self.prompt = Some(crate::sidebar::Prompt::DeleteQuickCommand(command));
            ui.close();
        }
    }

    fn quick_in_group(
        &mut self,
        ctx: &egui::Context,
        workspace: &Path,
        second: bool,
        command: QuickCommand,
    ) {
        if self.workspace.as_deref() != Some(workspace)
            || !actions(self).iter().any(|(_, c)| **c == command)
            || (second
                && self
                    .benches
                    .get(workspace)
                    .is_none_or(|tabs| tabs.group.is_none()))
        {
            return;
        }
        if command.agent {
            self.review_quick_prompt(workspace.to_owned(), second, command.text);
            return;
        }
        if command.text.chars().any(char::is_control) {
            self.error = Some(
                "A terminal quick command must be a single line without control characters.".into(),
            );
            return;
        }
        // Shell configuration can reject the launch synchronously. Never
        // attach this input to an older request, even in the same group.
        let next = self.session_starts.len();
        self.start_terminal_in_group(ctx, workspace.to_owned(), vec![], None, second, None);
        if let Some(launch) = self.session_starts.get_mut(next)
            && let LaunchTarget::Tab(slot) = launch.target
            && let Some(tabs) = self.benches.get_mut(workspace)
        {
            if !command.label.trim().is_empty() {
                tabs.titles
                    .insert(Tab::Starting(slot).key(), command.label.trim().to_owned());
            }
            tabs.recent_quick[usize::from(second)] = Some(Box::new(command.clone()));
            launch.quick = Some(command);
        }
    }
}

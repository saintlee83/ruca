//! The settings pages that need no file of their own, each a list of groups.
use super::{
    Desktop, Icon, RichText, Ui, calendar_date, controls, diagnose, egui, end_row_before_combo,
    group, named, quiet, row, scrollback, shortcuts, theme, worked_for,
};
use crate::{
    job::Job, review::custom_command, shortcuts::Command, terminal::feel::settings as feel,
};

impl Desktop {
    pub(super) fn git_settings(&mut self, ui: &mut Ui) {
        let known = self.poll_username(ui.ctx());
        group(ui, "Branches", |ui| {
            // Orca's Branch prefix: the Git username, one typed, or none.
            row(ui, "Branch prefix", "", |ui| {
                let mode = &mut self.settings.branch_prefix_mode;
                ui.selectable_value(mode, "git-username".to_owned(), "Git username");
                ui.selectable_value(mode, "custom".to_owned(), "Custom");
                ui.selectable_value(mode, "none".to_owned(), "None");
            });
            let note = match self.settings.branch_prefix_mode.as_str() {
                "git-username" if !known => "Reading the Git username…".to_owned(),
                "git-username" => match self.git_username() {
                    Some(_) => format!("New branches start with {}", self.branch_prefix()),
                    None => "No git username configured".to_owned(),
                },
                "none" => "No prefix will be applied".to_owned(),
                _ => {
                    named(
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings.branch_prefix)
                                .hint_text("e.g. feature/")
                                .desired_width(200.0),
                        ),
                        "Branch prefix",
                    );
                    "New worktrees' branch names start with it.".to_owned()
                }
            };
            quiet(ui, &note);
            // Orca's Keep local main up to date.
            controls::switch_row(
                ui,
                &mut self.settings.refresh_local_base,
                "Keep local main up to date",
            );
            quiet(
                ui,
                "When creating a workspace, refresh the remote base and fast-forward its local branch (e.g. main or master) for accurate comparisons like git diff main...HEAD. Skip branches with uncommitted changes or local-only commits.",
            );
            let choices = [(false, "Lowercase"), (true, "Uppercase key")];
            let upper = row(
                ui,
                "Jira issue key case",
                "Suggest proj-123 or PROJ-123 for new Jira workspaces and branches. Existing names and manual edits stay unchanged.",
                |ui| controls::segmented(ui, self.settings.jira_uppercase_key, &choices),
            );
            if let Some(upper) = upper {
                self.settings.jira_uppercase_key = upper;
            }
            crate::creation::naming::setting(ui, &mut self.settings.workspace_auto_name);
        });
        group(ui, "Source Control", |ui| {
            let bases = [(false, "Repository default"), (true, "Branch upstream")];
            let upstream = row(
                ui,
                "Default compare base",
                "Choose which base Source Control uses for committed-change comparisons. Branch upstream follows the current branch and falls back to the repository default branch when no upstream exists.",
                |ui| controls::segmented(ui, self.settings.compare_upstream, &bases),
            );
            if let Some(upstream) = upstream {
                self.settings.compare_upstream = upstream;
            }
            let orders = [(false, "Changes first"), (true, "Staged first")];
            let staged = row(
                ui,
                "Source control group order",
                "Choose whether Staged Changes or Changes appear first in Source Control.",
                |ui| controls::segmented(ui, self.settings.staged_first, &orders),
            );
            if let Some(staged) = staged {
                self.settings.staged_first = staged;
            }
        });
        // Orca's Hosted-review creation defaults.
        group(ui, "Pull request creation defaults", |ui| {
            controls::switch_row(ui, &mut self.settings.pull_as_draft, "Draft by default");
            quiet(
                ui,
                "Create pull requests as drafts unless changed in the form.",
            );
            controls::switch_row(
                ui,
                &mut self.settings.open_created_pull,
                "Open pull request after creation",
            );
            quiet(
                ui,
                "Open the created pull request in your browser after submit.",
            );
        });
        // Orca's Source Control AI: the agent that writes commit messages.
        group(ui, "Source Control AI defaults", |ui| {
            let able: Vec<&'static str> = self
                .agents
                .iter()
                .map(|a| a.id)
                .filter(|id| crate::review::headless_args(id, None).is_some())
                .collect();
            row(
                ui,
                "Source Control agent",
                "Writes commit messages, pull request titles and descriptions, and chat and workspace names, and tidies bot memory. Claude and Codex can, or a command of your own.",
                |ui| {
                    let chosen = &mut self.settings.source_control_agent;
                    let shown = match chosen.as_str() {
                        "" => "Use default agent".to_owned(),
                        custom_command::CHOICE => "Custom command".to_owned(),
                        id => id.to_owned(),
                    };
                    egui::ComboBox::from_id_salt("source-control-agent")
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(chosen, String::new(), "Use default agent");
                            for id in &able {
                                ui.selectable_value(chosen, (*id).to_owned(), *id);
                            }
                            let custom = custom_command::CHOICE.to_owned();
                            ui.selectable_value(chosen, custom, "Custom command");
                        });
                    named(
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings.source_control_model)
                                .hint_text("model")
                                .desired_width(140.0),
                        ),
                        "Source Control model",
                    );
                },
            );
            row(
                ui,
                "Custom command",
                "Runs when the Source Control agent is Custom command: in the workspace folder, without a shell, and only after something you do. The nightly memory upkeep never runs it. Use {prompt} to pass input as an argument or omit it to use stdin.",
                |ui| {
                    named(
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings.source_control_command)
                                .hint_text("e.g. ollama run llama3.1 {prompt}")
                                .font(egui::TextStyle::Monospace)
                                .desired_width(320.0),
                        ),
                        "Custom command",
                    );
                },
            );
            // Orca's action recipes: what each Source Control AI action tells its agent.
            controls::rule(ui);
            let header = egui::CollapsingHeader::new(RichText::new("Action recipes").size(14.0));
            controls::section(ui, header, "action-recipes", |ui| {
                quiet(
                    ui,
                    "Command template for each action. Use {basePrompt} where Ruca's own prompt goes; leave empty for the prompt alone.",
                );
                let recipes = &mut self.settings.action_recipes;
                for (key, title) in crate::recipes::ACTIONS {
                    ui.label(RichText::new(title).size(13.5));
                    named(
                        ui.add(
                            egui::TextEdit::multiline(recipes.entry(key.to_owned()).or_default())
                                .hint_text("{basePrompt}")
                                .desired_rows(2)
                                .desired_width(f32::INFINITY),
                        ),
                        title,
                    );
                }
                recipes.retain(|_, t| !t.trim().is_empty());
            });
        });
    }

    pub(super) fn terminal_settings(&mut self, ui: &mut Ui) {
        // Orca's Terminal shell: the default one, or a program of the user's.
        group(ui, "Terminal shell", |ui| {
            #[cfg(target_os = "macos")]
            crate::workbench::terminal_app::picker(ui, &mut self.settings.terminal_application);
            // The field stays while it is emptied to type another shell.
            let id = egui::Id::new("custom-shell-program");
            let mut custom =
                !self.settings.terminal_shell.is_empty() || ui.memory(|m| m.has_focus(id));
            row(
                ui,
                "Shell",
                "Choose what Ruca opens for new local terminal panes.",
                |ui| {
                    if ui.selectable_label(!custom, "Default shell").clicked() {
                        ui.memory_mut(|m| m.surrender_focus(id));
                        let typed = std::mem::take(&mut self.settings.terminal_shell);
                        if !typed.is_empty() {
                            self.settings.unused_shell = typed;
                        }
                        custom = false;
                    }
                    if ui.selectable_label(custom, "Custom shell").clicked() && !custom {
                        self.settings.terminal_shell =
                            match std::mem::take(&mut self.settings.unused_shell) {
                                typed if typed.is_empty() => "/bin/zsh".to_owned(),
                                typed => typed,
                            };
                        custom = true;
                    }
                },
            );
            if custom {
                named(
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.terminal_shell)
                            .id(id)
                            .hint_text("/bin/zsh")
                            .desired_width(320.0),
                    ),
                    "Custom shell program",
                );
                row(ui, "Shell arguments", "", |ui| {
                    named(
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings.shell_arguments)
                                .hint_text("-l")
                                .desired_width(200.0),
                        ),
                        "Shell arguments",
                    );
                });
            }
        });
        // Orca's typography: a font of the system by name, its weight and line height.
        group(ui, "Terminal typography", |ui| {
            row(
                ui,
                "Font size",
                "Default terminal font size for new panes and live updates.",
                |ui| {
                    named(
                        ui.add(
                            egui::Slider::new(&mut self.settings.terminal_font_size, 9.0..=24.0)
                                .step_by(1.0),
                        ),
                        "Font size",
                    );
                },
            );
            row(ui, "Font family", "", |ui| {
                named(
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings.terminal_font_family)
                            .hint_text("JetBrains Mono (built-in)")
                            .desired_width(200.0),
                    ),
                    "Font family",
                );
                end_row_before_combo(ui);
                let chooser = egui::ComboBox::from_id_salt("terminal-font-weight")
                    .selected_text(self.settings.terminal_font_weight.clone())
                    .show_ui(ui, |ui| {
                        for weight in ["Regular", "Medium", "SemiBold", "Bold"] {
                            ui.selectable_value(
                                &mut self.settings.terminal_font_weight,
                                weight.to_owned(),
                                weight,
                            );
                        }
                    });
                controls::name(&chooser.response, "Font weight");
            });
            let family = self.settings.terminal_font_family.trim();
            if !family.is_empty() && !theme::terminal_family_found(ui.ctx()) {
                quiet(
                    ui,
                    &format!(
                        "No {family} {} font file was found; the built-in font is used.",
                        self.settings.terminal_font_weight
                    ),
                );
            }
            use crate::terminal::Ligatures;
            let modes = [
                (Ligatures::Auto, "Auto"),
                (Ligatures::On, "On"),
                (Ligatures::Off, "Off"),
            ];
            let mode = row(
                ui,
                "Font ligatures",
                "Auto enables ligatures for known coding fonts.",
                |ui| controls::segmented(ui, self.settings.terminal_ligatures, &modes),
            );
            if let Some(mode) = mode {
                self.settings.terminal_ligatures = mode;
            }
            crate::terminal::font_preview(ui);
            row(ui, "Line height", "", |ui| {
                named(
                    ui.add(
                        egui::Slider::new(&mut self.settings.terminal_line_height, 0.8..=2.0)
                            .step_by(0.05),
                    ),
                    "Line height",
                );
            });
        });
        group(ui, "Terminal cursor", |ui| {
            row(
                ui,
                "Cursor shape",
                "Default cursor appearance for Ruca terminal panes.",
                |ui| {
                    for (shape, label) in [
                        ("bar", "Bar"),
                        ("block", "Block"),
                        ("underline", "Underline"),
                    ] {
                        let chosen = &mut self.settings.cursor_shape;
                        ui.selectable_value(chosen, shape.to_owned(), label);
                    }
                },
            );
            controls::switch_row(ui, &mut self.settings.cursor_blink, "Blinking cursor");
            quiet(ui, "Make the selected cursor shape blink.");
            feel::cursor(ui, &mut self.settings.terminal_feel);
        });
        self.terminal_theme_settings(ui);
        // Orca's Window and Terminal panes.
        group(ui, "Window", |ui| {
            for (label, about, value) in [
                (
                    "Horizontal padding",
                    "Space on each side of the terminal, in pixels.",
                    &mut self.settings.terminal_padding_x,
                ),
                (
                    "Vertical padding",
                    "Space above and below the terminal, in pixels.",
                    &mut self.settings.terminal_padding_y,
                ),
            ] {
                row(ui, label, about, |ui| {
                    named(
                        ui.add(egui::Slider::new(value, 0.0..=32.0).step_by(1.0)),
                        label,
                    );
                });
            }
            feel::hide(ui, &mut self.settings.terminal_feel);
        });
        group(ui, "Terminal panes", |ui| {
            row(ui, "Inactive pane opacity", "Dim unfocused panes.", |ui| {
                named(
                    ui.add(
                        egui::Slider::new(&mut self.settings.inactive_pane_opacity, 0.0..=1.0)
                            .step_by(0.05),
                    ),
                    "Inactive pane opacity",
                );
            });
        });
        group(ui, "Rendering", |ui| {
            feel::rendering(ui, &mut self.settings.terminal_feel);
        });
        // Orca's terminal interaction.
        group(ui, "Interaction", |ui| {
            feel::scrolling(ui, &mut self.settings.terminal_feel);
            controls::switch_row(
                ui,
                &mut self.settings.right_click_paste,
                "Right-click to paste",
            );
            quiet(
                ui,
                "Right-click pastes the clipboard into the terminal. Use Ctrl+right-click to open the context menu.",
            );
            feel::follow(ui, &mut self.settings.terminal_feel);
            controls::switch_row(ui, &mut self.settings.copy_on_select, "Copy on select");
            feel::trim(ui, &mut self.settings.terminal_feel);
            controls::switch_row(
                ui,
                &mut self.settings.osc52_clipboard,
                "Allow TUI clipboard writes (OSC 52)",
            );
            quiet(
                ui,
                "Let programs in the terminal copy to the system clipboard through OSC 52, including over SSH.",
            );
        });
        // Orca's Link routing and Terminal URL clicks.
        group(ui, "Link routing", |ui| {
            let mut in_ruca = self.settings.links_in_ruca.unwrap_or(true);
            let label = "Open http(s) links in Ruca's built-in browser";
            if controls::switch_row(ui, &mut in_ruca, label).changed() {
                self.settings.links_in_ruca = Some(in_ruca);
            }
        });
        group(ui, "Terminal URL clicks", |ui| {
            let choices = [
                ("actions", "Actions"),
                ("open", "Open URL"),
                ("terminal", "Leave to terminal"),
            ];
            for (label, choice) in [
                ("Plain click", &mut self.settings.plain_click),
                ("Middle click", &mut self.settings.middle_click),
            ] {
                row(ui, label, "", |ui| {
                    for (value, name) in choices {
                        ui.selectable_value(choice, value.to_owned(), name);
                    }
                });
            }
            quiet(
                ui,
                "Choose whether a click shows actions, opens the URL, or leaves it to the terminal. Cmd/Ctrl-click always opens directly.",
            );
        });
        group(ui, "Advanced", |ui| {
            scrollback::setting(ui, &mut self.settings.scrollback_rows);
            row(
                ui,
                "Word separators",
                "Characters that end a word when you double-click to select.",
                |ui| {
                    named(
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings.word_separators)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(200.0),
                        ),
                        "Word separators",
                    );
                },
            );
            if cfg!(target_os = "macos") {
                controls::switch_row(ui, &mut self.settings.option_as_alt, "Option as Alt");
                quiet(
                    ui,
                    "Controls whether the macOS Option key sends Alt/Esc sequences or composes characters.",
                );
            }
        });
    }

    pub(super) fn quick_command_settings(&mut self, ui: &mut Ui) {
        group(ui, "Saved commands", |ui| {
            quiet(
                ui,
                "Saved items appear in the tab bar menu for one-click run.",
            );
            if self.settings.quick_commands.is_empty() {
                quiet(ui, "No quick commands saved.");
            }
            // Orca's Search commands, by name and by text.
            let id = egui::Id::new("quick-command-settings-search");
            let mut query: String = ui.data(|d| d.get_temp(id)).unwrap_or_default();
            let commands = self.settings.quick_commands.iter().enumerate();
            let mut found: Vec<_> = commands
                .filter_map(|(index, command)| Some((command.rank(&query)?, index, command)))
                .collect();
            if !self.settings.quick_commands.is_empty() {
                let field = egui::TextEdit::singleline(&mut query)
                    .id(id)
                    .hint_text("Search commands")
                    .desired_width(f32::INFINITY);
                named(ui.add(field), "Search commands");
                ui.data_mut(|d| d.insert_temp(id, query));
                if found.is_empty() {
                    quiet(ui, "No commands match this search.");
                }
            }
            found.sort_by_key(|(rank, ..)| *rank);
            let (mut edit, mut remove) = (None, None);
            for (_, index, command) in found {
                let action = if command.agent { "Agent" } else { "Terminal" };
                let scope = command
                    .project
                    .as_deref()
                    .map_or("Global", |path| path.rsplit('/').next().unwrap_or(path));
                row(ui, command.name(), "", |ui| {
                    ui.label(
                        RichText::new(format!("{action} · {scope}"))
                            .size(12.0)
                            .weak(),
                    );
                    if ui.small_button("Edit").clicked() {
                        edit = Some(index);
                    }
                    if ui.small_button("Delete").clicked() {
                        remove = Some(index);
                    }
                });
            }
            if let Some(index) = edit {
                let command = self.settings.quick_commands[index].clone();
                self.quick_edit = Some((Some(index), command));
            }
            if let Some(index) = remove {
                let command = self.settings.quick_commands[index].clone();
                self.error = None;
                self.prompt = Some(crate::sidebar::Prompt::DeleteQuickCommand(command));
            }
            controls::rule(ui);
            if ui.button("Add Quick Command").clicked() {
                self.quick_edit = Some((None, crate::state::QuickCommand::default()));
            }
        });
    }

    pub(super) fn input_settings(&mut self, ui: &mut Ui) {
        group(ui, "Tabs", |ui| {
            controls::switch_row(ui, &mut self.settings.preview_tabs, "Preview tabs");
            quiet(
                ui,
                "Single-clicking a file reuses one preview tab until you edit or pin it.",
            );
        });
        // Orca's Saving.
        group(ui, "Saving", |ui| {
            controls::switch_row(ui, &mut self.settings.autosave, "Autosave");
            if self.settings.autosave {
                row(
                    ui,
                    "Autosave delay",
                    "How long Ruca waits after your last edit before saving automatically.",
                    |ui| {
                        named(
                            ui.add(
                                egui::Slider::new(
                                    &mut self.settings.autosave_delay_ms,
                                    200..=10_000,
                                )
                                .suffix(" ms"),
                            ),
                            "Autosave delay",
                        );
                    },
                );
            }
            controls::switch_row(ui, &mut self.settings.format_on_save, "Format on save");
            quiet(
                ui,
                "Format text before manual saves. Configure a formatter command in Settings > Projects.",
            );
            controls::switch_row(ui, &mut self.settings.final_newline, "Insert final newline");
            quiet(
                ui,
                "Add a line break when saving a non-empty code file that does not end with one. Off by default.",
            );
            row(
                ui,
                "End of line",
                "Line ending files are saved with. Auto keeps each file's own.",
                |ui| {
                    for (value, name) in [("auto", "Auto"), ("lf", "LF"), ("crlf", "CRLF")] {
                        let chosen = &mut self.settings.line_endings;
                        ui.selectable_value(chosen, value.to_owned(), name);
                    }
                },
            );
        });
        // Orca's Editor.
        group(ui, "Editor", |ui| {
            row(
                ui,
                "Editor font family",
                "Font used by file editors and diff views. Leave empty to follow the terminal font.",
                |ui| {
                    named(
                        ui.add(
                            egui::TextEdit::singleline(&mut self.settings.editor_font_family)
                                .hint_text("Same as terminal font")
                                .desired_width(220.0),
                        ),
                        "Editor font family",
                    );
                },
            );
            let family = self.settings.editor_font_family.trim();
            if !family.is_empty() && !theme::editor_family_found(ui.ctx()) {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!("No {family} font file was found; the terminal font is used."),
                );
            }
            controls::switch_row(ui, &mut self.settings.word_wrap, "Editor word wrap");
            quiet(
                ui,
                "Wrap long lines in file editors instead of requiring horizontal scrolling.",
            );
            controls::switch_row(ui, &mut self.settings.inline_blame, "Inline Git blame");
            quiet(
                ui,
                "Show who last changed the cursor line, and when, at the end of the line.",
            );
        });
        // Orca's Diffs.
        group(ui, "Diffs", |ui| {
            let views = [(false, "Inline"), (true, "Side-by-side")];
            let split = row(
                ui,
                "Default diff view",
                "Preferred presentation format for showing git diffs by default.",
                |ui| controls::segmented(ui, self.settings.split_diff, &views),
            );
            if let Some(split) = split {
                self.settings.split_diff = split;
            }
            let options = [(false, "Off"), (true, "On")];
            let show = row(
                ui,
                "Show whitespace in diffs",
                "Show leading and trailing whitespace differences in diffs.",
                |ui| controls::segmented(ui, self.settings.diff_show_whitespace, &options),
            );
            if let Some(show) = show {
                self.settings.diff_show_whitespace = show;
            }
            controls::switch_row(ui, &mut self.settings.diff_word_wrap, "Diff word wrap");
            quiet(
                ui,
                "Wrap long lines in diff editors instead of requiring horizontal scrolling.",
            );
            let options = [(false, "Off"), (true, "On")];
            let collapse = row(
                ui,
                "Collapse unchanged lines",
                "Show changes with surrounding lines. Expand hidden lines as needed. All changes always collapses unchanged lines.",
                |ui| controls::segmented(ui, self.settings.diff_collapse_unchanged, &options),
            );
            if let Some(collapse) = collapse {
                self.settings.diff_collapse_unchanged = collapse;
            }
            let options = [(true, "Shown"), (false, "Hidden")];
            let shown = row(
                ui,
                "Default diff file tree",
                "Show or hide the file tree when opening combined diff views.",
                |ui| controls::segmented(ui, self.settings.diff_tree_visible, &options),
            );
            if let Some(shown) = shown {
                self.settings.diff_tree_visible = shown;
            }
        });
    }

    pub(super) fn notification_settings(&mut self, ui: &mut Ui) {
        group(ui, "Desktop notifications", |ui| {
            controls::switch_row(ui, &mut self.settings.notifications, "Enable notifications");
            quiet(ui, "Native system notifications for background events.");
            #[cfg(target_os = "macos")]
            if self.settings.notifications && crate::notify::refused(ui.ctx()) {
                ui.colored_label(ui.visuals().warn_fg_color, crate::notify::REFUSED);
            }
            controls::rule(ui);
            ui.add_enabled_ui(self.settings.notifications, |ui| {
                let s = &mut self.settings;
                for (on, title, about) in [
                    (
                        &mut s.notify_complete,
                        "Agent task complete",
                        "A coding agent finishes and becomes idle.",
                    ),
                    (
                        &mut s.notify_needs_input,
                        "Agent needs input",
                        "A coding agent asks for permission or has a question. In a terminal \
                         this needs Agent status hooks.",
                    ),
                    (
                        &mut s.notify_bell,
                        "Terminal bell",
                        "A background terminal emits a bell character.",
                    ),
                    (
                        &mut s.notify_hidden,
                        "Notify about hidden workspaces",
                        "Workspaces of projects hidden from the sidebar.",
                    ),
                    (
                        &mut s.notify_suppress_focused,
                        "Suppress while focused",
                        "Skip notifications when the triggering worktree is already visible.",
                    ),
                ] {
                    controls::switch_row(ui, on, title);
                    quiet(ui, about);
                }
            });
            #[cfg(target_os = "macos")]
            {
                let badge = &mut self.settings.dock_unread_badge;
                controls::switch_row(ui, badge, crate::dock_badge::LABEL);
                quiet(
                    ui,
                    "How many agents and chats are unread in Activity, also while notifications are off. Off by default.",
                );
            }
            controls::rule(ui);
            crate::notify::test_button(ui, &self.settings);
        });
        // Orca's Notification sound.
        group(ui, "Notification sound", |ui| {
            ui.add_enabled_ui(self.settings.notifications, |ui| {
                quiet(
                    ui,
                    "Choose the alert Ruca plays when a desktop notification is delivered.",
                );
                crate::notify::sound::chooser(ui, &mut self.settings);
            });
        });
        group(ui, "In-app notices", |ui| {
            controls::switch_row(ui, &mut self.settings.disk_space_notices, "Low disk space");
            quiet(
                ui,
                "Show an in-app warning when a local workspace disk has less than 10 GiB or 5% available, whichever is smaller.",
            );
        });
    }

    pub(super) fn shortcut_settings(&mut self, ui: &mut Ui) {
        group(ui, "Keyboard shortcuts", |ui| {
            // Orca's Shortcuts in terminal.
            let policies = [(false, "Ruca first"), (true, "Terminal first")];
            let first = row(
                ui,
                "Shortcuts in terminal",
                "Choose whether Ruca or the focused terminal wins when shortcuts overlap.",
                |ui| controls::segmented(ui, self.settings.terminal_first, &policies),
            );
            if let Some(first) = first {
                self.settings.terminal_first = first;
            }
            controls::rule(ui);
            self.keybinding_controls(ui);
        });
        // Orca's Find shortcuts and its status filters.
        ui.add_space(16.0);
        ui.horizontal_wrapped(|ui| {
            named(
                ui.add(
                    egui::TextEdit::singleline(&mut self.shortcut_search)
                        .hint_text("Search command or keys")
                        .desired_width(240.0),
                ),
                "Search shortcuts",
            );
            if !self.shortcut_search.is_empty()
                && controls::small_icon_button(ui, Icon::Close, "Clear shortcut search").clicked()
            {
                self.shortcut_search.clear();
            }
            for (filter, name) in [
                ("all", "All"),
                ("modified", "Modified"),
                ("unassigned", "Unassigned"),
                ("conflicts", "Conflicts"),
            ] {
                ui.selectable_value(&mut self.shortcut_filter, filter, name);
            }
        });
        self.rebind(ui);
        self.mission_control_read
            .update(ui.ctx(), &mut self.mission_control);
        let system = self.mission_control.as_deref().unwrap_or_default();
        let chords = &self.settings.shortcuts;
        let wanted = self.shortcut_search.trim().to_lowercase();
        let rows: Vec<_> = shortcuts::listed(chords)
            .into_iter()
            .filter(|(command, keys)| {
                let said = keys
                    .iter()
                    .map(|k| shortcuts::said(ui.ctx(), k).to_lowercase());
                let found = wanted.is_empty()
                    || command.title().to_lowercase().contains(&wanted)
                    || command.action().to_lowercase().contains(&wanted)
                    || (*command == Command::ToggleChangesView
                        && ["editor", "diff", "diff viewer", "uncommitted"]
                            .iter()
                            .any(|word| word.contains(&wanted)))
                    || said.into_iter().any(|k| k.contains(&wanted));
                // Orca lists the board's toggle only where there is a board. Of the agents'
                // commands, those of the installed ones, and any that still has keys.
                let offered = (*command != Command::ToggleBoard || self.settings.workspace_board)
                    && (self.startable(*command) || !keys.is_empty());
                found
                    && offered
                    && match self.shortcut_filter {
                        "modified" => shortcuts::modified(chords, *command),
                        "unassigned" => keys.is_empty(),
                        "conflicts" => {
                            shortcuts::conflicts(chords, *command)
                                || shortcuts::blocked(chords, *command, system)
                        }
                        _ => true,
                    }
            })
            .collect();
        if rows.is_empty() {
            quiet(ui, "No shortcuts match those filters.");
        }
        let mut change = None;
        for name in [
            "Global",
            "Tabs",
            "Tab Navigation",
            "Quick Commands",
            "Terminal Panes",
            "Chat",
            "Editors",
            "File Explorer",
            "Bots",
            "Agents",
        ] {
            let mine: Vec<_> = rows.iter().filter(|(c, _)| c.group() == name).collect();
            if mine.is_empty() {
                continue;
            }
            group(ui, name, |ui| {
                for (command, keys) in mine {
                    let blocked = shortcuts::blocked(&self.settings.shortcuts, *command, system);
                    if let Some(asked) = self.shortcut_row(ui, *command, keys, blocked) {
                        change = Some(asked);
                    }
                }
            });
        }
        if let Some(change) = change {
            self.change_shortcut(change);
        }
        group(ui, "Bound where they apply", |ui| {
            egui::Grid::new("fixed-shortcuts")
                .num_columns(2)
                .spacing([32.0, 6.0])
                .show(ui, |ui| {
                    // Bound where they apply, so a terminal keeps the same keys.
                    let mut shown = "";
                    let rows = shortcuts::FIXED.iter().chain(shortcuts::STEPS);
                    for &(title, modifiers, key) in rows {
                        // Only the usual keys of each.
                        if std::mem::replace(&mut shown, title) == title {
                            continue;
                        }
                        ui.label(RichText::new(title).size(13.5));
                        let keys = egui::KeyboardShortcut::new(modifiers, key);
                        ui.label(
                            RichText::new(ui.ctx().format_shortcut(&keys))
                                .monospace()
                                .weak(),
                        );
                        ui.end_row();
                    }
                });
        });
        if self.keybindings.has_overrides() {
            ui.add_space(8.0);
            if ui
                .button("Reset shortcuts")
                .on_hover_text(
                    "Remove this platform’s overrides and restore shared bindings or defaults.",
                )
                .clicked()
            {
                self.update_shortcuts(None);
            }
        }
    }

    pub(super) fn stats_settings(&mut self, ui: &mut Ui) {
        // Read now and then: the page is redrawn far more often than this changes.
        let fresh = |(at, _): &(std::time::Instant, _)| at.elapsed().as_secs() < 5;
        if let Some(read) = self.reading_stats.as_ref().and_then(Job::poll) {
            self.reading_stats = None;
            self.stats = Some((std::time::Instant::now(), read.unwrap_or_default()));
        }
        if self.reading_stats.is_none() && !self.stats.as_ref().is_some_and(fresh) {
            let profile = self.store.profile_dir().to_owned();
            self.reading_stats = Some(Job::start(ui.ctx(), move || {
                ruca_workspace::activity_stats::summary(&profile)
            }));
        }
        let Some((_, stats)) = &self.stats else {
            return;
        };
        let since = stats
            .first_event_at
            .filter(|at| *at > 0)
            .and_then(|first| calendar_date(first, jiff::tz::TimeZone::system()));
        group(ui, "Activity", |ui| {
            if let Some(since) = since {
                quiet(ui, &format!("Tracking since {since}"));
            }
            for (title, value) in [
                ("Agents spawned", stats.total_agents_spawned.to_string()),
                ("Time agents worked", worked_for(stats.total_agent_time_ms)),
                ("PRs created", stats.total_prs_created.to_string()),
            ] {
                row(ui, title, "", |ui| {
                    ui.label(RichText::new(value).monospace().weak());
                });
            }
        });
    }

    pub(super) fn advanced_settings(&mut self, ui: &mut Ui) {
        // Orca's Experimental: Terminal attention.
        group(ui, "Experimental", |ui| {
            controls::switch_row(
                ui,
                &mut self.settings.terminal_attention,
                "Terminal attention",
            );
            quiet(
                ui,
                "Keeps a pane-level highlight visible after terminal bell or agent-completion events until you interact with that pane. Experimental while we tune the signal.",
            );
        });
        // The same now-and-then reading, and again for another workspace.
        let read = |(at, path, _): &(std::time::Instant, Option<_>, _)| {
            at.elapsed().as_secs() < 5 && *path == self.workspace
        };
        // It runs Git and gh, so off the UI thread.
        if let Some((path, job)) = &self.diagnosing
            && let Some(checks) = job.poll()
        {
            let checks = checks.unwrap_or_else(|e| vec![("fail".to_owned(), e.to_string())]);
            self.diagnostics = Some((std::time::Instant::now(), path.clone(), checks));
            self.diagnosing = None;
        }
        if self.diagnosing.is_none() && !self.diagnostics.as_ref().is_some_and(read) {
            let path = self.workspace.clone();
            let of = path.clone();
            let job = crate::job::Job::start(ui.ctx(), move || Ok(diagnose(of.as_deref())));
            self.diagnosing = Some((path, job));
        }
        let shown = self
            .diagnostics
            .as_ref()
            .filter(|(_, path, _)| *path == self.workspace);
        group(ui, "Diagnostics", |ui| {
            let p = theme::palette(ui.ctx());
            if shown.is_none() {
                quiet(ui, "Checking…");
            }
            for (status, message) in shown.iter().flat_map(|d| &d.2) {
                let (mark, color) = match status.as_str() {
                    "pass" => ("OK", p.git_added),
                    "fail" => ("Failed", p.destructive),
                    _ => ("Check", p.status_warning),
                };
                controls::rule(ui);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(mark).size(12.5).color(color));
                    ui.label(RichText::new(message).size(13.5));
                });
            }
        });
    }
}

//! The tools only this bot has, under the bot in Settings: MCP servers its turns start with
//! beside those its agent has already. As in Orca, a tool is added, edited and removed.
use super::{controls, theme};
use crate::{job::Job, terminal::home_folder};
use eframe::egui::{self, Context, RichText, Ui, WidgetInfo, WidgetType};
use ruca_sessions::{
    Store,
    chat::{
        Provider,
        bots::{
            Bot,
            own_tools::{Secret, Server, Tool, supported},
        },
        shell_env,
    },
};
use std::{collections::HashSet, fs, io, path::Path};

mod sign_in;
#[cfg(test)]
mod tests;

struct Read {
    tools: Vec<Tool>,
    /// The servers the bot's agent has by its own settings.
    taken: HashSet<String>,
    /// A missing file is fine. An existing but unreadable configuration
    /// cannot establish that a name is available for sign-in.
    sign_in_error: Option<String>,
}

/// What is typed. Each way to reach a server keeps its fields while the other is on show.
#[derive(Default)]
struct Form {
    old: Option<Tool>,
    name: String,
    remote: bool,
    url: String,
    headers: Vec<Secret>,
    command: String,
    args: Vec<String>,
    env: Vec<Secret>,
}

#[derive(Default)]
pub(super) struct Tools {
    /// A closed view keeps what is typed until Settings shows it again.
    pub open: bool,
    reading: Option<Job<Read>>,
    read: Option<Read>,
    form: Option<Form>,
    saving: Option<Job<()>>,
    removing: Option<Tool>,
    sign_in: sign_in::State,
    error: Option<String>,
}

/// Best-effort hints for providers with no sign-in button. For an OAuth
/// provider, sign_in::configured_names must be able to check every file.
fn json_names(path: &Path, places: &[&str], names: &mut HashSet<String>) {
    let text = fs::read_to_string(path).unwrap_or_default();
    let config: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    for place in places {
        let servers = config.pointer(place).and_then(|at| at.as_object());
        names.extend(servers.into_iter().flat_map(|at| at.keys().cloned()));
    }
}

fn taken(provider: Provider, cwd: &Path) -> io::Result<HashSet<String>> {
    let mut names = HashSet::new();
    match provider {
        Provider::Claude => {
            let set = std::env::var_os("CLAUDE_CONFIG_DIR").is_some_and(|dir| !dir.is_empty());
            let user = match set {
                true => home_folder(Some("CLAUDE_CONFIG_DIR"), ".claude")
                    .map(|dir| dir.join(".claude.json")),
                false => home_folder(None, ".claude.json"),
            };
            if let Some(user) = user {
                let project = cwd.to_string_lossy().replace('~', "~0").replace('/', "~1");
                let project = format!("/projects/{project}/mcpServers");
                json_names(&user, &["/mcpServers", &project], &mut names);
            }
            json_names(&cwd.join(".mcp.json"), &["/mcpServers"], &mut names);
        }
        Provider::Codex | Provider::OpenCode => {
            return sign_in::configured_names(provider, cwd);
        }
        Provider::Gemini => {
            let user = home_folder(Some("GEMINI_CLI_HOME"), "").map(|home| home.join(".gemini"));
            for folder in [user, Some(cwd.join(".gemini"))].into_iter().flatten() {
                json_names(&folder.join("settings.json"), &["/mcpServers"], &mut names);
            }
        }
        Provider::Copilot => {
            if let Some(user) = home_folder(Some("COPILOT_HOME"), ".copilot") {
                json_names(&user.join("mcp-config.json"), &["/mcpServers"], &mut names);
            }
        }
        _ => {}
    }
    Ok(names)
}

/// The first variable of `tool` that neither the login shell nor Ruca itself has.
fn unset(tool: &Tool) -> Option<&str> {
    let known = shell_env::status() != shell_env::Status::Reading;
    let set = |name: &str| {
        shell_env::is_set(name) || std::env::var_os(name).is_some_and(|value| !value.is_empty())
    };
    tool.variables().find(|name| known && !set(name))
}

fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut names = (2..).map(|n| format!("{}-{n}", &name[..name.len().min(58)]));
    names.find(|name| !taken(name)).expect("the numbers go on")
}

/// A field with a name of its own for a screen reader.
fn field(ui: &mut Ui, text: &mut String, name: &str, hint: &str, width: f32) {
    let edit = egui::TextEdit::singleline(text)
        .id_salt(name)
        .hint_text(hint)
        .desired_width(width);
    let shown = ui.add(edit);
    shown.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, name));
}

fn captioned(ui: &mut Ui, text: &mut String, name: &str, hint: &str) {
    ui.label(name);
    field(ui, text, name, hint, f32::INFINITY);
}

fn remove_row(ui: &mut Ui, what: &str) -> bool {
    let button = controls::ghost_button(ui, true, "Remove");
    button.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("Remove {what}")));
    button.clicked()
}

/// Rows of a header or variable and where its value comes from.
fn secrets(ui: &mut Ui, rows: &mut Vec<Secret>, what: &str, hint: &str) {
    let mut gone = None;
    for (at, row) in rows.iter_mut().enumerate() {
        let n = at + 1;
        ui.push_id((what, at), |ui| {
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 110.) / 2.;
                field(ui, &mut row.key, &format!("{what} {n} name"), hint, width);
                let from = format!("{what} {n} environment variable");
                field(ui, &mut row.variable, &from, "NAME_OF_VARIABLE", width);
                if remove_row(ui, &format!("{} {n}", what.to_lowercase())) {
                    gone = Some(at);
                }
            });
        });
    }
    if let Some(gone) = gone {
        rows.remove(gone);
        crate::focus::fields_changed(ui);
    }
    if controls::ghost_button(ui, true, &format!("+ Add {}", what.to_lowercase())).clicked() {
        rows.push(Secret::default());
    }
}

impl Tools {
    pub(super) fn editing_or_busy(&self) -> bool {
        self.unsent() || self.saving.is_some() || self.removing.is_some() || self.sign_in.busy()
    }

    pub(super) fn unsent(&self) -> bool {
        self.form.as_ref().is_some_and(|form| {
            let began = Form::new(form.old.as_ref()).tool();
            // The other kind of server without a word in it is no change.
            let empty = [&form.name, &form.url, &form.command].map(|text| text.trim().is_empty());
            form.tool() != began && empty != [true; 3]
        })
    }
}

impl Form {
    fn new(old: Option<&Tool>) -> Self {
        let mut form = Self {
            remote: true,
            old: old.cloned(),
            ..Self::default()
        };
        let Some(tool) = old else {
            return form;
        };
        form.name.clone_from(&tool.name);
        match tool.server.clone() {
            Server::Url { url, headers } => (form.url, form.headers) = (url, headers),
            Server::Command { command, args, env } => {
                form.remote = false;
                (form.command, form.args, form.env) = (command, args, env);
            }
        }
        form
    }

    fn tool(&self) -> Tool {
        let rows = |rows: &[Secret]| {
            let rows = rows.iter().map(|row| Secret {
                key: row.key.trim().into(),
                variable: row.variable.trim().into(),
            });
            rows.collect()
        };
        Tool {
            name: self.name.trim().into(),
            server: if self.remote {
                Server::Url {
                    url: self.url.trim().into(),
                    headers: rows(&self.headers),
                }
            } else {
                Server::Command {
                    command: self.command.trim().into(),
                    args: self.args.clone(),
                    env: rows(&self.env),
                }
            },
        }
    }

    /// Whether to save, and whether to close.
    fn ui(&mut self, ui: &mut Ui, bot: &Bot, read: &Read, saving: bool) -> (bool, bool) {
        let title = if self.old.is_some() {
            "Edit tool"
        } else {
            "Add a tool"
        };
        ui.label(RichText::new(title).strong());
        ui.label("Server type");
        let kinds = [(true, "Connect to a URL"), (false, "Run a command")];
        if let Some(remote) = controls::segmented(ui, self.remote, &kinds) {
            self.remote = remote;
        }
        captioned(ui, &mut self.name, "Server name", "");
        if self.remote {
            captioned(ui, &mut self.url, "Server URL", "https://example.com/mcp");
            ui.weak("Streamable HTTP · localhost means this bot’s computer.");
            ui.label("Headers");
            secrets(ui, &mut self.headers, "Header", "Authorization");
        } else {
            captioned(ui, &mut self.command, "Executable", "npx");
            ui.label("Arguments");
            let mut gone = None;
            for (at, arg) in self.args.iter_mut().enumerate() {
                ui.push_id(("argument", at), |ui| {
                    ui.horizontal(|ui| {
                        let name = format!("Argument {}", at + 1);
                        // An argument can have several lines, which a one-line field would join.
                        let edit = egui::TextEdit::multiline(arg)
                            .desired_rows(1)
                            .desired_width(ui.available_width() - 100.);
                        let shown = ui.add(edit);
                        shown
                            .widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, &name));
                        if remove_row(ui, &name.to_lowercase()) {
                            gone = Some(at);
                        }
                    });
                });
            }
            if let Some(gone) = gone {
                self.args.remove(gone);
                crate::focus::fields_changed(ui);
            }
            if controls::ghost_button(ui, true, "+ Add argument").clicked() {
                self.args.push(String::new());
            }
            ui.weak("One exact argument per row. Spaces and empty arguments are preserved.");
            ui.label("Environment variables");
            secrets(ui, &mut self.env, "Variable", "API_KEY");
            ui.weak("The command runs in this bot’s home folder on this computer. Only add software you trust.");
        }
        ui.weak("Ruca saves the name of the environment variable that holds a value, never the value. The rest is saved as typed, so keep keys out of it.");

        let tool = self.tool();
        let own = |name: &str| self.old.as_ref().is_some_and(|old| old.name == name);
        let taken = |name: &str| {
            !own(name)
                && (read.taken.contains(name) || read.tools.iter().any(|tool| tool.name == name))
        };
        let used = taken(&tool.name);
        if used {
            ui.weak(format!(
                "A tool named {} already exists. Choose another name.",
                tool.name
            ));
            // Another name cannot be saved, and has no safe place to cut it.
            if tool.name.is_ascii() {
                let free = free_name(&tool.name, taken);
                if ui.button(format!("Use {free}")).clicked() {
                    self.name = free;
                }
            }
        }
        let problem = tool.problem();
        // Nothing is wrong yet with a form nobody has filled in.
        if let Some(problem) = problem.filter(|_| !tool.name.is_empty()) {
            ui.weak(problem);
        } else if let Some(name) = unset(&tool) {
            ui.weak(not_set(name));
        }
        let changed = self.old.as_ref() != Some(&tool);
        ui.horizontal(|ui| {
            let label = match (saving, &self.old) {
                (true, _) => "Saving…",
                (_, Some(_)) => "Save changes",
                (_, None) => "Add",
            };
            let ready = problem.is_none() && !used && changed && !saving;
            let save = controls::primary_button(ui, ready, label);
            let save =
                save.on_hover_text(format!("{} has it from its next turn on", bot.role.name));
            (
                save.clicked(),
                controls::ghost_button(ui, !saving, "Cancel").clicked(),
            )
        })
        .inner
    }
}

fn not_set(name: &str) -> String {
    format!(
        "{name} is not set. The bot starts without this tool until your login shell sets it and Ruca has read the shell again."
    )
}

impl Tools {
    pub(super) fn show(&mut self, ctx: &Context, sessions: &Store, bot: &Bot) {
        self.open = true;
        self.load(ctx, sessions, bot);
    }

    fn load(&mut self, ctx: &Context, sessions: &Store, bot: &Bot) {
        let (store, id, provider, cwd) = (sessions.clone(), bot.id, bot.provider, bot.cwd.clone());
        self.reading = Some(Job::start(ctx, move || {
            let tools = store.chats()?.bot_tools(id)?;
            let (taken, sign_in_error) = match taken(provider, &cwd) {
                Ok(names) => (names, None),
                Err(e) => (HashSet::new(), Some(e.to_string())),
            };
            Ok(Read {
                tools,
                taken,
                sign_in_error,
            })
        }));
    }

    fn write(
        &mut self,
        ctx: &Context,
        sessions: &Store,
        change: impl FnOnce(&ruca_sessions::chat::Chats) -> io::Result<()> + Send + 'static,
    ) {
        let store = sessions.clone();
        self.error = None;
        self.saving = Some(Job::start(ctx, move || change(&store.chats()?)));
    }

    fn poll(&mut self, ctx: &Context, sessions: &Store, bot: &Bot) {
        if let Some(result) = self.saving.as_ref().and_then(Job::poll) {
            self.saving = None;
            match result {
                // Only the one that was on show when it was saved can be open.
                Ok(()) if self.removing.take().is_none() => self.form = None,
                Ok(()) => {}
                Err(error) => {
                    self.removing = None;
                    self.error = Some(error.to_string());
                }
            }
            // A refused change means the list shown is out of date.
            self.load(ctx, sessions, bot);
        }
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            match result {
                Ok(read) => self.read = Some(read),
                Err(error) => self.error = Some(format!("Couldn’t read these tools. {error}")),
            }
        }
    }

    pub(super) fn ui(&mut self, ui: &mut Ui, sessions: &Store, bot: &Bot) {
        self.poll(ui.ctx(), sessions, bot);
        let name = &bot.role.name;
        ui.weak(format!(
            "Only {name} gets these, in addition to your own tools."
        ));
        let usable = supported(bot.provider);
        if bot.provider == Provider::Gemini {
            ui.weak("Bot tools require Gemini CLI 0.68.0 or later with ACP enabled. A turn that cannot open the tools through ACP stops before sending.");
        }
        if !usable {
            ui.weak(format!(
                "{:?} cannot be given tools for one bot. {name} starts without them.",
                bot.provider
            ));
        } else if bot.provider != Provider::OpenCode {
            ui.weak("The bot asks you only while it answers a message you wrote to it. Without Full access its other work may be refused a tool that your own settings do not allow.");
        }
        if let Some(error) = &self.error {
            ui.colored_label(theme::palette(ui.ctx()).destructive, error);
            if self.read.is_none() && self.reading.is_none() && ui.button("Retry").clicked() {
                self.error = None;
                self.load(ui.ctx(), sessions, bot);
            }
        }
        self.sign_in.follow(ui, sessions, bot);
        let Some(read) = self.read.take() else {
            if self.reading.is_some() {
                crate::motion::spinner(ui);
            }
            return;
        };
        if read.tools.is_empty() {
            ui.weak("No tools yet.");
        }
        let free = self.form.is_none()
            && self.saving.is_none()
            && self.removing.is_none()
            && self.reading.is_none()
            && !self.sign_in.busy();
        if let Some(why) = &read.sign_in_error {
            ui.colored_label(theme::palette(ui.ctx()).status_warning, why);
            if controls::ghost_button(ui, free, "Refresh MCP settings").clicked() {
                self.load(ui.ctx(), sessions, bot);
            }
        }
        for tool in &read.tools {
            ui.push_id(&tool.name, |ui| {
                ui.separator();
                ui.label(RichText::new(&tool.name).strong());
                let what = match &tool.server {
                    Server::Url { url, .. } => url,
                    Server::Command { command, .. } => command,
                };
                ui.add(egui::Label::new(RichText::new(what).weak()).truncate());
                if let Some(name) = unset(tool) {
                    ui.weak(not_set(name));
                }
                ui.horizontal_wrapped(|ui| {
                    if tool.supports_sign_in(bot.provider)
                        && read.sign_in_error.is_none()
                        && !read.taken.contains(&tool.name)
                        && controls::ghost_button(ui, free, "Sign in…").clicked()
                    {
                        self.sign_in.ask(bot, tool);
                    }
                    for remove in [false, true] {
                        let label = if remove { "Remove…" } else { "Edit" };
                        let button = controls::ghost_button(ui, free, label);
                        button.widget_info(|| {
                            let label = format!("{label} {}", tool.name);
                            WidgetInfo::labeled(WidgetType::Button, free, label)
                        });
                        if button.clicked() {
                            self.error = None;
                            match remove {
                                true => self.removing = Some(tool.clone()),
                                false => self.form = Some(Form::new(Some(tool))),
                            }
                        }
                    }
                });
            });
        }
        if let Some(form) = &mut self.form {
            ui.separator();
            // Undo stays with the fields of this tool.
            let tool = egui::Id::new((bot.id, form.old.as_ref().map(|old| &old.name)));
            let saving = self.saving.is_some();
            let shown = ui.push_id(tool, |ui| form.ui(ui, bot, &read, saving));
            let (save, close) = shown.inner;
            if save || close {
                // The next new tool has the same fields.
                crate::focus::fields_changed(ui);
            }
            if save {
                let (id, old, tool) = (bot.id, form.old.clone(), form.tool());
                self.write(ui.ctx(), sessions, move |chats| {
                    chats.save_bot_tool(id, old.as_ref(), &tool)
                });
            } else if close {
                self.form = None;
                self.error = None;
            }
        } else if usable && controls::ghost_button(ui, free, "Add a tool").clicked() {
            self.error = None;
            self.form = Some(Form::new(None));
        }
        self.read = Some(read);
        self.question(ui.ctx(), sessions, bot);
    }

    fn question(&mut self, ctx: &Context, sessions: &Store, bot: &Bot) {
        let Some(tool) = self.removing.clone() else {
            return;
        };
        let busy = self.saving.is_some();
        let mut remove = false;
        let modal = egui::Modal::new(egui::Id::new("remove-bot-tool"))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                controls::dialog_width(ui, 360.);
                let title = format!("Remove {}?", tool.name);
                ui.label(RichText::new(title).size(16.).strong());
                ui.label(format!(
                    "{} can no longer use {}. You can add it again any time.",
                    bot.role.name, tool.name
                ));
                ui.add_space(8.);
                ui.horizontal(|ui| {
                    remove = controls::destructive_button(ui, !busy, "Remove").clicked();
                    if controls::ghost_button(ui, !busy, "Cancel").clicked() {
                        ui.close();
                    }
                });
            });
        if remove {
            let id = bot.id;
            self.write(ctx, sessions, move |chats| chats.remove_bot_tool(id, &tool));
        } else if !busy && modal.should_close() {
            self.removing = None;
        }
    }
}

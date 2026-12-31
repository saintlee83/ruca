//! Orca's Plugins settings page: the plugin system's switch, the plugins installed (trusted
//! workers and theme packs) with their own switches, and plugins added from a folder.

mod adds;
mod page;
pub(crate) mod panels;
mod settings;
#[cfg(test)]
mod tests;

use crate::Desktop;
use crate::controls;
use crate::icons::{self, Icon};
use crate::job::Job;
use crate::settings::quiet;
use crate::theme;
use eframe::egui::{self, RichText, Ui};
use ruca_plugins::{Kind, Overview, Review};
use ruca_workspace::Store;
use serde_json::Value;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How old what the page shows may get before it is read again.
const FRESH: Duration = Duration::from_secs(5);

/// A plugin as the page lists it: a worker, or a theme pack described the same way.
struct Listed {
    kind: Kind,
    plugin: Overview,
    themes: Vec<PackTheme>,
    /// It comes with Ruca: it can be turned off but not removed.
    bundled: bool,
}

/// A theme of a pack, by the `pack/id` the settings know it by.
#[derive(Clone)]
struct PackTheme {
    key: String,
    title: String,
    dark: bool,
}

/// The installed plugins, and the log of the worker whose page is open.
struct Read {
    listed: Vec<Listed>,
    log: Option<Log>,
}

struct Log {
    worker: String,
    /// None when it could not be read.
    lines: Option<Vec<String>>,
}

/// What waits for a confirmation on the page.
enum Asking {
    /// A folder to add, with what reading it found.
    Add(PathBuf, Value),
    /// A worker to turn on, after its consent.
    Enable(String, String, Vec<String>, String),
    Remove(String, Kind, String),
}

/// The page's state.
#[derive(Default)]
pub(crate) struct Plugins {
    read: Option<Read>,
    /// When `read` came in; None when it is out of date.
    read_at: Option<Instant>,
    reading: Option<Job<Read>>,
    /// Why the last reading failed.
    failed: Option<String>,
    /// What the plugin system is being switched to.
    switching: Option<bool>,
    asking: Option<Asking>,
    /// Supplied by a link. The user chooses its folder separately.
    requested: Option<String>,
    /// A change under way, and what it asks next.
    acting: Option<Job<Option<Asking>>>,
    /// A command run from a plugin's page.
    running: Option<adds::Run>,
    /// The plugin whose own page is open.
    open: Option<(Kind, String)>,
    /// Whether that page scrolls to its log once drawn.
    show_log: bool,
    edits: settings::Edits,
}

impl Plugins {
    pub(crate) fn request_install(&mut self, key: String) {
        if self.asking.is_none() && self.acting.is_none() {
            self.requested = Some(key);
        }
    }
    pub(crate) fn unsent(&self, places: &mut Vec<String>) {
        if self.edits.unsent() {
            places.push("Settings of a plugin".into());
        }
    }

    pub(crate) fn page_key(&self) -> Option<&str> {
        self.open.as_ref().map(|(_, key)| key.as_str())
    }

    pub(crate) fn close_page(&mut self) {
        self.open = None;
    }

    fn open_page(&mut self, kind: Kind, key: &str, show_log: bool) {
        self.open = Some((kind, key.to_owned()));
        self.show_log = show_log;
        // The listing has no log of this one yet.
        self.outdated();
    }

    /// Reads again. A reading under way began before the change it has to show.
    fn outdated(&mut self) {
        self.read_at = None;
        self.reading = None;
    }

    fn act(
        &mut self,
        ctx: &egui::Context,
        work: impl FnOnce() -> io::Result<Option<Asking>> + Send + 'static,
    ) {
        self.acting = Some(Job::start(ctx, work));
    }
}

/// A plugin's status, in the order that matters.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Broken,
    Review,
    Failed,
    Off,
    On,
}

impl Status {
    fn of(plugin: &Overview, system_on: bool) -> Self {
        if plugin.problem.is_some() {
            Self::Broken
        } else if plugin.review.is_some() {
            Self::Review
        } else if !plugin.enabled || !system_on {
            Self::Off
        } else if plugin.failed_at.is_some() {
            Self::Failed
        } else {
            Self::On
        }
    }

    /// The dot and the word, never colour alone.
    fn show(self, ui: &mut Ui) {
        let p = theme::palette(ui.ctx());
        let (word, ink, dot) = match self {
            Self::Broken => ("Can’t load", p.destructive, p.destructive),
            Self::Review => ("Needs review", p.foreground, p.status_warning),
            // A worker starts afresh for each run, so a failure does not leave it stopped.
            Self::Failed => ("Last run failed", p.destructive, p.destructive),
            Self::Off => ("Off", p.muted_foreground, p.muted_foreground),
            Self::On => ("On", p.muted_foreground, p.status_success),
        };
        let word = RichText::new(word).size(12.0).color(ink);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            // A card lays its row out from the right; the dot stays before the word.
            let from_right = ui.layout().prefer_right_to_left();
            if from_right {
                ui.label(word.clone());
            }
            let (rect, _) = ui.allocate_exact_size(egui::vec2(6.0, 12.0), egui::Sense::hover());
            if self == Self::Off {
                ui.painter().circle_stroke(rect.center(), 2.5, (1.0, dot));
            } else {
                ui.painter().circle_filled(rect.center(), 3.0, dot);
            }
            if !from_right {
                ui.label(word);
            }
        });
    }
}

/// One line of the plugin's own text: no breaks and nothing that hides or reorders it.
fn plain(text: &str) -> String {
    plain_block(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The plugin's own text with its lines, bounded like the longest setting.
fn plain_block(text: &str) -> String {
    let bounded: String = text.chars().take(10_000).collect();
    crate::chat::hidden::strip(&bounded, None, None).0
}

/// Orca's Alpha tag on the Plugins heading: what it means is its tooltip and its accessible
/// name.
pub(crate) fn alpha_tag(ui: &mut Ui) {
    const NOTICE: &str = "The plugin interface may change. Expect nuances.";
    let ink = crate::theme::palette(ui.ctx()).status_warning;
    let text = ui
        .painter()
        .layout_no_wrap("Alpha".into(), crate::theme::sans(11.0), ink);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(text.size().x + 16.0, 20.0), egui::Sense::hover());
    let edge = (1.0, ink.gamma_multiply(0.25));
    ui.painter()
        .rect_stroke(rect, 10, edge, egui::StrokeKind::Inside);
    ui.painter()
        .galley(rect.center() - text.size() / 2.0, text, ink);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, NOTICE));
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_role(egui::accesskit::Role::Note);
    });
    response.on_hover_text(NOTICE);
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

/// What a worker asks to do, by the capabilities its manifest declares.
fn access(value: &Value) -> Vec<String> {
    value["capabilities"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["kind"].as_str().or(c.as_str()).map(str::to_owned))
        .collect()
}

/// What a capability lets a worker do. One Ruca gives nothing for keeps its own name.
fn ability(capability: &str) -> String {
    match capability {
        "workspace:read" => "Read project and workspace names, paths, and branches".into(),
        "storage:own" => "Store its own data".into(),
        "settings:own" => "Read and change its own settings".into(),
        other => plain(other),
    }
}

/// What the plugin in `folder` is, without installing it.
fn inspect(store: &Store, folder: &Path) -> io::Result<Value> {
    ruca_plugins::manage(store, &folder.display().to_string(), None, None, None)
}

/// The installed plugins, those that need the user first, and the log of `open`.
fn read(store: &Store, open: Option<String>) -> io::Result<Read> {
    let packs = store.installed_theme_packs()?.into_iter();
    let mut listed: Vec<_> = packs
        .map(|(key, pack)| Listed {
            kind: Kind::Theme,
            bundled: pack.bundled,
            themes: pack
                .themes
                .into_iter()
                .map(|(id, theme)| PackTheme {
                    key: format!("{key}/{id}"),
                    title: theme.title,
                    dark: theme.dark,
                })
                .collect(),
            plugin: Overview {
                key,
                unsupported: pack.unsupported,
                name: pack.name,
                version: pack.version,
                enabled: pack.enabled,
                ..Default::default()
            },
        })
        .chain(
            ruca_plugins::overview(store)?
                .into_iter()
                .map(|plugin| Listed {
                    kind: Kind::Worker,
                    plugin,
                    themes: vec![],
                    bundled: false,
                }),
        )
        .collect();
    listed.sort_by_cached_key(|l| {
        let calm = matches!(Status::of(&l.plugin, true), Status::Off | Status::On);
        (calm, l.plugin.name.to_lowercase())
    });
    let log = open.map(|worker| Log {
        lines: ruca_plugins::owner_logs(store, &worker, None, false)
            .ok()
            .map(|log| page::log_lines(&log, &jiff::tz::TimeZone::system())),
        worker,
    });
    Ok(Read { listed, log })
}

/// The switch and menu of a plugin, shared by its card and its page.
#[derive(Default)]
struct Chosen {
    asking: Option<Asking>,
    toggle: Option<(String, Kind, bool)>,
    /// Its page, and whether to scroll to the log.
    open: Option<(Kind, String, bool)>,
    /// A theme to use for its mode, and a command to run, by its ID and title.
    theme: Option<PackTheme>,
    run: Option<(String, String)>,
}

/// Draws them from the right.
fn plugin_controls(
    ui: &mut Ui,
    listed: &Listed,
    system_on: bool,
    idle: bool,
    in_page: bool,
) -> Chosen {
    let Listed { kind, plugin, .. } = listed;
    let name = plain(&plugin.name);
    let status = Status::of(plugin, system_on);
    let mut chosen = Chosen::default();
    let consent = || {
        plugin.fingerprint.as_ref().map(|fingerprint| {
            Asking::Enable(
                plugin.key.clone(),
                name.clone(),
                plugin.capabilities.clone(),
                fingerprint.clone(),
            )
        })
    };
    let label = format!("More actions for {name}");
    let menu = controls::small_icon_button(ui, Icon::Ellipsis, &label);
    egui::Popup::menu(&menu).show(|ui| {
        let worker = *kind == Kind::Worker;
        if !in_page && controls::menu_item(ui, Icon::Info, "Details").clicked() {
            chosen.open = Some((*kind, plugin.key.clone(), false));
        }
        if !in_page && worker && controls::menu_item(ui, Icon::FileText, "View logs").clicked() {
            chosen.open = Some((*kind, plugin.key.clone(), true));
        }
        if controls::menu_item(ui, Icon::Copy, "Copy plugin ID").clicked() {
            crate::toast::copy(ui.ctx(), plugin.key.clone(), "plugin ID");
        }
        if let Some(hash) = plugin.fingerprint.as_ref().filter(|_| in_page)
            && controls::menu_item(ui, Icon::Hash, "Copy content hash").clicked()
        {
            crate::toast::copy(ui.ctx(), hash.clone(), "content hash");
        }
        if listed.bundled {
            return;
        }
        ui.separator();
        let remove = controls::menu_row(ui, Icon::Trash2, "Remove…");
        if ui.add_enabled(idle, remove).clicked() {
            chosen.asking = Some(Asking::Remove(plugin.key.clone(), *kind, name.clone()));
        }
    });
    if status == Status::Review {
        if ui.add_enabled(idle, egui::Button::new("Review")).clicked() {
            chosen.asking = consent();
        }
        return chosen;
    }
    let mut on = plugin.enabled;
    let label = format!("{} {name}", if on { "Disable" } else { "Enable" });
    let switch = ui
        .add_enabled_ui(idle && status != Status::Broken, |ui| {
            controls::switch(ui, &mut on, &label)
        })
        .inner;
    if status == Status::Failed {
        let p = theme::palette(ui.ctx());
        let at = switch.rect.right_top() + egui::vec2(-2.0, 2.0);
        ui.painter().circle_filled(at, 6.0, p.background);
        ui.painter().circle_filled(at, 4.0, p.destructive);
    }
    if switch.changed() {
        // A worker is turned on only after Orca's consent to what it can do.
        if *kind == Kind::Worker && on {
            chosen.asking = consent();
        } else {
            chosen.toggle = Some((plugin.key.clone(), *kind, on));
        }
    }
    chosen
}

impl Desktop {
    /// Takes in what finished off the UI thread, on any page, so that an edit left behind is
    /// still saved.
    pub(crate) fn poll_plugins(&mut self, ctx: &egui::Context) {
        let shown = self.page == crate::Page::Settings
            && self.settings_project.is_none()
            && self.settings_pane == crate::settings::Pane::Plugins;
        let page = &mut self.plugins;
        if let Some(done) = page.acting.as_ref().and_then(Job::poll) {
            page.acting = None;
            page.switching = None;
            page.outdated();
            // The themes chosen from read the plugins again.
            self.appearance = None;
            match done {
                Ok(None) => {}
                Ok(asking) => page.asking = asking,
                Err(e) => self.error = Some(plain(&e.to_string())),
            }
        }
        if let Some(done) = page.running.as_ref().and_then(|run| run.poll(ctx)) {
            page.running = None;
            // Its log, and whether its last run failed.
            page.outdated();
            if let Err(e) = done {
                self.error = Some(e);
            }
        }
        if let Some(done) = page.reading.as_ref().and_then(Job::poll) {
            page.reading = None;
            page.read_at = Some(Instant::now());
            match done {
                Ok(read) => {
                    page.failed = None;
                    let there = |(kind, key): &(Kind, String)| {
                        read.listed
                            .iter()
                            .any(|l| l.kind == *kind && l.plugin.key == *key)
                    };
                    // Removed here or in another window.
                    page.open = page.open.take().filter(there);
                    page.edits.read_again();
                    page.read = Some(read);
                }
                Err(e) => page.failed = Some(e.to_string()),
            }
        }
        let on_page = page
            .open
            .as_ref()
            .filter(|(kind, _)| shown && *kind == Kind::Worker)
            .map(|(_, key)| key.as_str());
        let (saved, failed) = page.edits.poll(ctx, &self.store, on_page);
        if saved {
            page.outdated();
        }
        if failed.is_some() {
            self.error = failed;
        }
    }

    pub(crate) fn plugins_settings(&mut self, ui: &mut Ui) {
        let local_only = self.remote.has_destination();
        if local_only {
            ui.strong("Local only");
            ui.label("This page manages plugins on this computer. Changes here leave the selected remote runtime untouched.");
            ui.add_space(8.);
        }
        let store = self.store.clone();
        // Orca's switch for the whole plugin system.
        let switching = self.plugins.switching;
        let mut on = switching.unwrap_or_else(|| store.plugin_system_enabled().unwrap_or(false));
        if self.plugins.page_key().is_none() {
            ui.add_space(10.0);
            crate::settings::card(ui, "plugin-system", |ui| {
                let page = &mut self.plugins;
                let switch = ui
                    .add_enabled_ui(page.acting.is_none(), |ui| {
                        controls::switch_row(ui, &mut on, "Plugins")
                    })
                    .inner;
                if switch.changed() {
                    page.switching = Some(on);
                    let store = store.clone();
                    // It waits for a plugin that runs to end.
                    page.act(ui.ctx(), move || {
                        store.set_plugin_system_enabled(on).map(|()| None)
                    });
                }
                if !on {
                    quiet(ui, "Plugins are off");
                }
            });
            ui.add_space(8.0);
        }
        self.plugins.refresh(ui.ctx(), &store);
        let page = &mut self.plugins;
        let idle = page.acting.is_none();
        let listed = page.read.as_ref().map_or(&[][..], |read| &read.listed[..]);
        let open = page.open.as_ref().and_then(|(kind, key)| {
            listed
                .iter()
                .find(|l| l.kind == *kind && l.plugin.key == *key)
        });
        if let Some(why) = &page.failed {
            let ink = theme::palette(ui.ctx()).destructive;
            ui.colored_label(ink, format!("Could not load plugins. {why}"));
        }
        let mut chosen = Chosen::default();
        if let Some(open) = open {
            let log = page.read.as_ref().and_then(|read| read.log.as_ref());
            let shown = page::Shown {
                listed: open,
                system_on: on,
                idle,
                log: log.filter(|log| log.worker == open.plugin.key),
                show_log: &mut page.show_log,
                now: adds::Now {
                    dark_theme: &self.settings.dark_theme,
                    light_theme: &self.settings.light_theme,
                    running: page.running.as_ref(),
                },
            };
            let back;
            (chosen, back) = shown.show(ui, &mut page.edits);
            if back {
                page.close_page();
            }
        } else {
            // Orca's Add plugin: from a folder, read first and added once trusted.
            if let Some(name) = page.requested.clone() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!(
                        "Install {name} from a folder you trust. The link cannot choose its files."
                    ));
                    if ui.small_button("Dismiss request").clicked() {
                        page.requested = None;
                    }
                });
            }
            let add = ui.add_enabled(idle, egui::Button::new("Add plugin from a folder…"));
            if let Some(folder) = crate::picker::folder(&add, "add-plugin", None) {
                let store = store.clone();
                let requested = page.requested.take();
                page.acting = Some(Job::start(ui.ctx(), move || {
                    let found = inspect(&store, &folder)?;
                    if let Some(key) = requested
                        && found["pluginKey"] != key
                    {
                        return Err(io::Error::other(format!(
                            "The chosen folder does not contain {key}. Nothing was installed."
                        )));
                    }
                    Ok(Some(Asking::Add(folder, found)))
                }));
            }
            crate::settings::section(ui, "Installed");
            if page.read.is_none() && page.failed.is_none() {
                quiet(ui, "Loading plugins…");
            }
            for plugin in listed {
                let picked = card(ui, plugin, on, idle);
                chosen.asking = chosen.asking.or(picked.asking);
                chosen.toggle = chosen.toggle.or(picked.toggle);
                chosen.open = chosen.open.or(picked.open);
                ui.add_space(4.0);
            }
        }
        if let Some(theme) = chosen.theme {
            let (mode, slot) = if theme.dark {
                ("dark", &mut self.settings.dark_theme)
            } else {
                ("light", &mut self.settings.light_theme)
            };
            *slot = theme.key;
            // Another window may have added the pack since the themes were read.
            self.appearance = None;
            if theme.dark != ui.visuals().dark_mode {
                let title = plain(&theme.title);
                crate::toast::info(ui.ctx(), format!("{title} set as your {mode} theme"));
            }
        }
        if let Some((command, (_, plugin))) = chosen.run.zip(page.open.clone()) {
            page.running = Some(adds::Run::start(ui.ctx(), &store, plugin, command));
        }
        if chosen.asking.is_some() {
            page.asking = chosen.asking;
        }
        if let Some((kind, key, show_log)) = chosen.open {
            page.open_page(kind, &key, show_log);
            ui.ctx().request_repaint();
        }
        if let Some((key, kind, enabled)) = chosen.toggle {
            let store = store.clone();
            page.act(ui.ctx(), move || {
                ruca_plugins::manage(&store, &key, Some(kind), Some(enabled), None)?;
                Ok(None)
            });
        }
        // The confirmations.
        let Some(asking) = &page.asking else { return };
        let (title, body, action) = match asking {
            Asking::Add(folder, found) => {
                let name = plain(found["name"].as_str().unwrap_or("This plugin"));
                let source = folder
                    .file_name()
                    .map_or_else(String::new, |n| plain(&n.to_string_lossy()));
                (
                    format!("Add {name}?"),
                    if found["execution"] == "data" {
                        format!(
                            "This theme is from {source}, not Ruca. Only install plugins from authors you trust."
                        )
                    } else {
                        format!(
                            "This plugin is from {source}, not Ruca. It runs the publisher’s code inside Ruca, so only install it if you trust {source}."
                        )
                    },
                    "Add plugin",
                )
            }
            Asking::Enable(_, name, access, _) => (
                format!("Enable {name}"),
                if access.is_empty() {
                    "It runs its code inside Ruca.".to_owned()
                } else {
                    format!(
                        "It runs its code inside Ruca and can:\n• {}",
                        access
                            .iter()
                            .map(|c| ability(c))
                            .collect::<Vec<_>>()
                            .join("\n• ")
                    )
                },
                "Enable plugin",
            ),
            Asking::Remove(_, _, name) => (
                format!("Remove {name}?"),
                "Its settings and data are removed with it.".to_owned(),
                "Remove",
            ),
        };
        let answer = egui::Modal::new(egui::Id::new("plugin-confirm")).show(ui.ctx(), |ui| {
            controls::dialog_width(ui, 420.0);
            ui.label(RichText::new(&title).strong());
            if local_only {
                ui.weak("This action applies only to the current local profile.");
            }
            // A plugin may ask for more than fits, and the buttons stay in reach.
            let tall = (ui.ctx().screen_rect().height() - 150.0).clamp(80.0, 320.0);
            egui::ScrollArea::vertical()
                .max_height(tall)
                .min_scrolled_height(tall)
                .show(ui, |ui| ui.label(&body));
            ui.horizontal(|ui| {
                if controls::primary_button(ui, true, action).clicked() {
                    return Some(true);
                }
                ui.button("Cancel").clicked().then_some(false)
            })
            .inner
        });
        let Some(confirmed) = answer.inner.or(answer.should_close().then_some(false)) else {
            return;
        };
        let asking = page.asking.take();
        if !confirmed {
            return;
        }
        let Some(asking) = asking else { return };
        self.plugins.act(ui.ctx(), move || match asking {
            Asking::Add(folder, found) if inspect(&store, &folder)? != found => {
                Err(io::Error::other(
                    "This plugin changed since you chose it. Add it from its folder again.",
                ))
            }
            // A worker added comes in turned off: Enable plugin then asks about what it can do.
            Asking::Add(folder, found) if found["execution"] == "trusted-worker" => {
                let added = ruca_plugins::install_folder(&store, &folder)?;
                let id = text(&added, "id");
                let worker = ruca_plugins::status(&store, &id, Some(Kind::Worker))?;
                let fingerprint = text(&worker, "approvalFingerprint");
                let name = plain(&text(&worker, "name"));
                Ok(Some(Asking::Enable(id, name, access(&worker), fingerprint)))
            }
            Asking::Add(folder, _) => store.install_theme_pack(&folder).map(|_| None),
            Asking::Enable(key, _, _, fingerprint) => {
                let kind = Some(Kind::Worker);
                ruca_plugins::manage(&store, &key, kind, Some(true), Some(&fingerprint)).map_err(
                    |e| match ruca_plugins::status(&store, &key, kind) {
                        Ok(now) if now["approvalFingerprint"] != fingerprint => io::Error::other(
                            "This plugin changed while you were reviewing it. Review it again.",
                        ),
                        _ => e,
                    },
                )?;
                Ok(None)
            }
            Asking::Remove(key, Kind::Worker, _) => {
                ruca_plugins::remove(&store, &key).map(|_| None)
            }
            Asking::Remove(key, Kind::Theme, _) => store.remove_theme_pack(&key).map(|_| None),
        });
    }
}

impl Plugins {
    /// Reads what the page shows when that is out of date, and again while it stays open:
    /// runs and other windows change it too.
    fn refresh(&mut self, ctx: &egui::Context, store: &Store) {
        ctx.request_repaint_after(FRESH);
        if self.reading.is_some() || self.read_at.is_some_and(|at| at.elapsed() < FRESH) {
            return;
        }
        let store = store.clone();
        let open = self.open.clone();
        self.reading = Some(Job::start(ctx, move || {
            let worker = open.filter(|(kind, _)| *kind == Kind::Worker);
            read(&store, worker.map(|(_, key)| key))
        }));
    }
}

/// A plugin in the list: its name opens its page.
fn card(ui: &mut Ui, listed: &Listed, system_on: bool, idle: bool) -> Chosen {
    let Listed { kind, plugin, .. } = listed;
    let p = theme::palette(ui.ctx());
    let mut chosen = Chosen::default();
    controls::card(p.card, p.border)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    chosen = plugin_controls(ui, listed, system_on, idle, false);
                    Status::of(plugin, system_on).show(ui);
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let kind_name = match kind {
                            Kind::Theme => "App theme",
                            Kind::Worker => "Background code",
                        };
                        let name = RichText::new(plain(&plugin.name)).size(13.5).strong();
                        // The name gives way to the rest of the row.
                        let widest = (ui.available_width() - 170.0).max(60.0);
                        let name = ui.scope(|ui| {
                            ui.set_max_width(widest);
                            ui.add(egui::Button::new(name).frame(false).truncate())
                        });
                        if name.inner.clicked() {
                            chosen.open = Some((*kind, plugin.key.clone(), false));
                        }
                        let line = format!("{kind_name} · {}", plain(&plugin.version));
                        ui.add(egui::Label::new(RichText::new(line).size(12.0).weak()).truncate());
                    });
                });
            });
            let (line, ink) = match page::trouble(plugin) {
                Some((_, body)) => (body.to_owned(), p.destructive),
                None if plugin.capabilities.is_empty() => return,
                None => {
                    let can: Vec<_> = plugin.capabilities.iter().map(|c| ability(c)).collect();
                    (
                        format!("Can access: {}", can.join(" · ")),
                        p.muted_foreground,
                    )
                }
            };
            ui.label(RichText::new(line).size(12.0).color(ink));
        });
    chosen
}

//! Orca's Plugins settings page: the plugin system's switch, the plugins installed (trusted
//! workers and theme packs) with their own switches, and plugins added from a folder.

use crate::Desktop;
use crate::controls;
use eframe::egui::{self, RichText, Ui};
use ruca_plugins::Kind;
use serde_json::Value;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// A plugin as the page lists it.
pub(crate) struct Listed {
    key: String,
    kind: Kind,
    name: String,
    version: String,
    enabled: bool,
    /// What a worker may do, by capability, and the fingerprint its consent names.
    access: Vec<String>,
    fingerprint: Option<String>,
}

/// What waits for a confirmation on the page.
pub(crate) enum Asking {
    /// A folder to add, with what reading it found.
    Add(PathBuf, Value),
    /// A worker to turn on, after its consent.
    Enable(String, String, Vec<String>, String),
    Remove(String, Kind, String),
}

/// The page's state.
#[derive(Default)]
pub(crate) struct Plugins {
    listed: Option<(Instant, Vec<Listed>)>,
    asking: Option<Asking>,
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

fn read(store: &ruca_workspace::Store) -> std::io::Result<Vec<Listed>> {
    let mut listed = vec![];
    for (key, pack) in store.installed_theme_packs()? {
        listed.push(Listed {
            key,
            kind: Kind::Theme,
            name: pack.name,
            version: pack.version,
            enabled: pack.enabled,
            access: vec![],
            fingerprint: None,
        });
    }
    for key in ruca_plugins::installed(store)? {
        let worker = ruca_plugins::status(store, &key, Some(Kind::Worker))?;
        listed.push(Listed {
            name: text(&worker, "name"),
            version: text(&worker, "version"),
            enabled: worker["enabled"].as_bool().unwrap_or(false),
            access: access(&worker),
            fingerprint: worker["approvalFingerprint"].as_str().map(str::to_owned),
            kind: Kind::Worker,
            key,
        });
    }
    listed.sort_by_key(|l| l.name.to_lowercase());
    Ok(listed)
}

impl Desktop {
    pub(crate) fn plugins_settings(&mut self, ui: &mut Ui) {
        let local_only = self.remote.has_destination();
        if local_only {
            ui.strong("Local only");
            ui.label("This page manages plugins on this computer. Changes here leave the selected remote runtime untouched.");
            ui.add_space(8.);
        }
        let quiet = |ui: &mut Ui, text: &str| {
            ui.label(RichText::new(text).size(12.5).weak());
        };
        let store = self.store.clone();
        // Orca's switch for the whole plugin system.
        let mut on = store.plugin_system_enabled().unwrap_or(false);
        if controls::switch_row(ui, &mut on, "Plugins").changed() {
            match store.set_plugin_system_enabled(on) {
                // The themes plugins give come and go with them.
                Ok(()) => self.appearance = None,
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if !on {
            quiet(ui, "Plugins are off");
        }
        let page = &mut self.plugins;
        let stale = page
            .listed
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(5));
        if stale {
            match read(&store) {
                Ok(listed) => page.listed = Some((Instant::now(), listed)),
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        // Orca's Add plugin: from a folder, read first and added once trusted.
        ui.horizontal(|ui| {
            if let Some(folder) =
                crate::picker::folder(&ui.button("Add plugin from a folder…"), "add-plugin", None)
            {
                let target = folder.display().to_string();
                match ruca_plugins::manage(&store, &target, None, None, None) {
                    Ok(found) => page.asking = Some(Asking::Add(folder, found)),
                    Err(e) => self.error = Some(e.to_string()),
                }
            }
        });
        ui.add_space(8.0);
        ui.label(RichText::new("Installed").size(12.0).strong());
        let listed = page.listed.as_ref().map_or(&[][..], |(_, l)| &l[..]);
        if listed.is_empty() {
            quiet(ui, "No plugins installed");
        }
        let mut change = None;
        let mut toggle = None;
        for plugin in listed {
            egui::Frame::new()
                .stroke((1.0, crate::theme::palette(ui.ctx()).border))
                .corner_radius(8)
                .inner_margin(10)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&plugin.name).size(13.5).strong());
                        let kind = match plugin.kind {
                            Kind::Theme => "App theme",
                            Kind::Worker => "Background code",
                        };
                        ui.label(
                            RichText::new(format!("{kind} · {}", plugin.version))
                                .size(12.0)
                                .weak(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let menu = controls::small_icon_button(
                                ui,
                                crate::icons::Icon::Ellipsis,
                                "Actions",
                            );
                            egui::Popup::menu(&menu).show(|ui| {
                                if ui.button("Copy plugin ID").clicked() {
                                    crate::toast::copy(ui.ctx(), plugin.key.clone(), "plugin ID");
                                    ui.close();
                                }
                                if ui.button("Remove…").clicked() {
                                    change = Some(Asking::Remove(
                                        plugin.key.clone(),
                                        plugin.kind,
                                        plugin.name.clone(),
                                    ));
                                    ui.close();
                                }
                            });
                            let mut enabled = plugin.enabled;
                            if ui
                                .checkbox(&mut enabled, "")
                                .on_hover_text(if enabled { "On" } else { "Off" })
                                .changed()
                            {
                                match (plugin.kind, enabled, &plugin.fingerprint) {
                                    // A worker is turned on only after Orca's consent to what it can do.
                                    (Kind::Worker, true, Some(fingerprint)) => {
                                        change = Some(Asking::Enable(
                                            plugin.key.clone(),
                                            plugin.name.clone(),
                                            plugin.access.clone(),
                                            fingerprint.clone(),
                                        ));
                                    }
                                    _ => toggle = Some((plugin.key.clone(), plugin.kind, enabled)),
                                }
                            }
                        });
                    });
                    if plugin.kind == Kind::Worker && !plugin.access.is_empty() {
                        ui.label(
                            RichText::new(format!("Can access: {}", plugin.access.join(", ")))
                                .size(12.0)
                                .weak(),
                        );
                    }
                });
            ui.add_space(4.0);
        }
        if change.is_some() {
            page.asking = change;
        }
        if let Some((key, kind, enabled)) = toggle {
            if let Err(e) = ruca_plugins::manage(&store, &key, Some(kind), Some(enabled), None) {
                self.error = Some(e.to_string());
            }
            page.listed = None;
            self.appearance = None;
        }
        // The confirmations.
        let Some(asking) = &page.asking else { return };
        let (title, body, action) = match asking {
            Asking::Add(folder, found) => {
                let name = found["name"].as_str().unwrap_or("This plugin");
                let source = folder
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                (
                    format!("Add {name}?"),
                    format!(
                        "This plugin is from {source}, not Ruca. It runs the publisher’s code inside Ruca, so only install it if you trust {source}."
                    ),
                    "Add plugin",
                )
            }
            Asking::Enable(_, name, access, _) => (
                format!("Enable {name}"),
                if access.is_empty() {
                    "It runs its code inside Ruca.".to_owned()
                } else {
                    format!(
                        "It runs its code inside Ruca and can access: {}.",
                        access.join(", ")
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
            ui.set_width(420.0);
            ui.label(RichText::new(&title).strong());
            if local_only {
                ui.weak("This action applies only to the current local profile.");
            }
            ui.label(&body);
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
        // A worker added comes in turned off: Enable plugin then asks about what it can do.
        let mut then = None;
        let done = match asking {
            Some(Asking::Add(folder, found)) => {
                if found["execution"] == "trusted-worker" {
                    ruca_plugins::install_folder(&store, &folder)
                        .and_then(|added| {
                            let id = added["id"].as_str().unwrap_or_default().to_owned();
                            ruca_plugins::status(&store, &id, Some(Kind::Worker)).map(|w| (id, w))
                        })
                        .map(|(id, worker)| {
                            if let Some(fingerprint) = worker["approvalFingerprint"].as_str() {
                                then = Some(Asking::Enable(
                                    id,
                                    text(&worker, "name"),
                                    access(&worker),
                                    fingerprint.to_owned(),
                                ));
                            }
                        })
                } else {
                    store.install_theme_pack(&folder).map(drop)
                }
            }
            Some(Asking::Enable(key, _, _, fingerprint)) => ruca_plugins::manage(
                &store,
                &key,
                Some(Kind::Worker),
                Some(true),
                Some(&fingerprint),
            )
            .map(drop),
            Some(Asking::Remove(key, Kind::Worker, _)) => {
                ruca_plugins::remove(&store, &key).map(drop)
            }
            Some(Asking::Remove(key, Kind::Theme, _)) => store.remove_theme_pack(&key),
            None => Ok(()),
        };
        if let Err(e) = done {
            self.error = Some(e.to_string());
        }
        self.plugins.listed = None;
        self.plugins.asking = then;
        // The themes chosen from read the plugins again.
        self.appearance = None;
    }
}

//! Which files the tree lists. As in Orca, the open file and the steps to the previous and
//! next file do not follow it.

use crate::{controls, icons::Icon};
use eframe::egui::{self, Ui};
use serde_json::Value;
use std::collections::BTreeSet;
use unicode_normalization::UnicodeNormalization;

#[derive(Default)]
pub(super) struct Filter {
    query: String,
    /// The extensions left out.
    excluded: BTreeSet<String>,
    hide_viewed: bool,
}

fn extension(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or_default();
    match name.rfind('.') {
        Some(at) if at > 0 && at + 1 < name.len() => name[at..].to_lowercase(),
        _ => "(no extension)".to_owned(),
    }
}

/// macOS and Git can spell the same accented or Korean name differently.
fn folded(text: &str) -> String {
    text.nfc().collect::<String>().to_lowercase()
}

impl Filter {
    pub fn active(&self) -> bool {
        !self.query.trim().is_empty() || !self.excluded.is_empty() || self.hide_viewed
    }

    pub fn hides_viewed(&self) -> bool {
        self.hide_viewed
    }

    #[cfg(test)]
    pub fn hiding_viewed() -> Self {
        Self {
            hide_viewed: true,
            ..Default::default()
        }
    }

    /// The files it leaves, by their place in `rows`.
    pub fn kept<'a>(&self, rows: &'a [Value], viewed: &BTreeSet<String>) -> Vec<(&'a str, usize)> {
        let query = folded(self.query.trim());
        rows.iter()
            .enumerate()
            .filter_map(|(index, row)| Some((row["filename"].as_str()?, index)))
            .filter(|(path, index)| {
                let row = &rows[*index];
                let text = || {
                    let from = row["previous_filename"].as_str().unwrap_or_default();
                    let status = row["status"].as_str().unwrap_or_default();
                    folded(&format!("{path} {from} {status}"))
                };
                (query.is_empty() || text().contains(&query))
                    && (self.excluded.is_empty() || !self.excluded.contains(&extension(path)))
                    && !(self.hide_viewed && viewed.contains(*path))
            })
            .collect()
    }

    /// Reports whether it changed.
    pub fn show(&mut self, ui: &mut Ui, rows: &[Value]) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 28.0).max(40.0);
            let field = egui::TextEdit::singleline(&mut self.query)
                .id_salt("file-filter")
                .hint_text("Filter files…")
                .desired_width(width);
            changed |= ui.add(field).changed();
            let button = controls::small_icon_button(ui, Icon::ListFilter, "Filter diff files");
            egui::Popup::menu(&button)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| changed |= self.menu(ui, rows));
        });
        changed
    }

    fn menu(&mut self, ui: &mut Ui, rows: &[Value]) -> bool {
        let mut changed = false;
        ui.strong("File extensions");
        let extensions: BTreeSet<_> = rows
            .iter()
            .filter_map(|row| Some(extension(row["filename"].as_str()?)))
            .collect();
        egui::ScrollArea::vertical()
            .max_height(240.0)
            .show(ui, |ui| {
                for extension in extensions {
                    let mut shown = !self.excluded.contains(&extension);
                    if ui.checkbox(&mut shown, &extension).changed() {
                        changed = true;
                        if shown {
                            self.excluded.remove(&extension);
                        } else {
                            self.excluded.insert(extension);
                        }
                    }
                }
            });
        ui.separator();
        let mut viewed = !self.hide_viewed;
        if ui.checkbox(&mut viewed, "Viewed files").changed() {
            changed = true;
            self.hide_viewed = !viewed;
        }
        if self.active() && ui.button("Reset filters").clicked() {
            changed = true;
            *self = Self::default();
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn files_are_kept_by_name_status_extension_and_viewed_mark() {
        let rows = [
            json!({"filename":"src/Main.RS","status":"modified"}),
            json!({"filename":"docs/new.md","previous_filename":"docs/old.md","status":"renamed"}),
            json!({"filename":".gitignore","status":"added"}),
            json!({"filename":"\u{1112}\u{1161}\u{11ab}.rs","status":"added"}),
        ];
        let viewed = BTreeSet::from(["src/Main.RS".to_owned()]);
        let kept = |filter: &Filter| -> Vec<usize> {
            let kept = filter.kept(&rows, &viewed);
            kept.into_iter().map(|(_, index)| index).collect()
        };
        for (query, expected) in [
            (" main ", vec![0]),
            ("OLD.md", vec![1]),
            ("added", vec![2, 3]),
            ("\u{d55c}", vec![3]),
            ("nothing", vec![]),
        ] {
            let filter = Filter {
                query: query.into(),
                ..Default::default()
            };
            assert_eq!(kept(&filter), expected, "{query}");
        }
        let mut filter = Filter {
            excluded: [".rs".to_owned()].into(),
            ..Default::default()
        };
        assert_eq!(kept(&filter), [1, 2]);
        filter.excluded = ["(no extension)".to_owned()].into();
        filter.hide_viewed = true;
        assert_eq!(kept(&filter), [1, 3]);
        assert!(filter.active() && !Filter::default().active());
    }
}

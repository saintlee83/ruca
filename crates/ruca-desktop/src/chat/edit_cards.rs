//! Orca's card for each edit an agent made, and the files a turn changed under its reply.
use super::{FileAction, Turn, appearance, controls, egui, hidden, message, steps::Step, theme};
use crate::{
    diff::Hunks,
    icons::{self, Icon},
};
use egui::{Align, Layout, RichText, Sense, Ui, vec2};
use ruca_sessions::chat::edits::{Edit, Kind};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

/// The files of a turn listed before Show more.
const SHOWN_FILES: usize = 5;

/// Where a step stands: its index in the turn, then in each subagent it is inside of.
pub(super) type Place = Vec<usize>;

/// A turn's number and one of its steps.
type Key = (u64, Place);

/// A card, and whether it stands under a file of the turn's list rather than among the steps.
type Card = (Key, bool);

#[derive(Default)]
pub(super) struct EditCards {
    /// The cards that are not as they start: folded among the steps, open under a file.
    toggled: HashSet<Card>,
    /// The files unfolded in a turn's list, by the first step that changed each.
    files: HashSet<Key>,
    /// The turns whose list shows all of its files.
    all: HashSet<u64>,
    /// The diffs of open cards, parsed and laid out once.
    diffs: HashMap<Card, Hunks>,
    rollups: HashMap<u64, Rollup>,
}

struct Rollup {
    /// The edits it was made from: a turn that still gains one is counted again.
    edits: usize,
    added: usize,
    removed: usize,
    partial: bool,
    files: Vec<Changed>,
}

struct Changed {
    full: PathBuf,
    /// From the agent's folder when it is inside it.
    path: String,
    added: usize,
    removed: usize,
    deleted: bool,
    diff: bool,
    steps: Vec<Place>,
}

/// The edit a step made. One that waits, failed or was denied keeps its plain line.
pub(super) fn landed(step: &Step) -> Option<&Edit> {
    step.edit.as_ref().filter(|edit| edit.landed)
}

/// Visits the edits that were made, a subagent's among them, as Orca counts them.
fn edits<'a>(steps: &'a [Step], place: &mut Place, visit: &mut impl FnMut(&Place, &'a Edit)) {
    for (index, step) in steps.iter().enumerate() {
        place.push(index);
        if let Some(edit) = landed(step) {
            visit(place, edit);
        }
        if let Some(agent) = &step.agent {
            edits(&agent.steps, place, visit);
        }
        place.pop();
    }
}

/// The edit made at a place.
fn at<'a>(steps: &'a [Step], place: &[usize]) -> Option<&'a Edit> {
    let (index, rest) = place.split_first()?;
    let step = steps.get(*index)?;
    match &step.agent {
        Some(agent) if !rest.is_empty() => at(&agent.steps, rest),
        _ => landed(step),
    }
}

/// Whether some of the steps, or of a subagent's among them, were not kept.
fn omitted(steps: &[Step]) -> bool {
    let mut agents = steps.iter().filter_map(|step| step.agent.as_ref());
    agents.any(|agent| agent.omitted || omitted(&agent.steps))
}

fn name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The path from the agent's folder when it is inside it, and nothing for that folder itself.
pub(super) fn within(path: &str, folder: &Path) -> String {
    let full = folder.join(ruca_workspace::simplified_path(Path::new(path)));
    let path = full.strip_prefix(folder).unwrap_or(&full);
    path.display().to_string()
}

/// The same for the user to read, with the line it leads to.
pub(super) fn shown((path, line): (&str, Option<u64>), folder: &Path) -> String {
    let short = within(path, folder);
    let path = hidden::reveal(if short.is_empty() { path } else { &short });
    match line {
        Some(line) => format!("{path}:{line}"),
        None => path,
    }
}

/// The path as a link in a reply gives it; its own characters stay part of the name.
fn link(path: &str, line: Option<u64>) -> String {
    let link = path.replace('%', "%25").replace(' ', "%20");
    match line {
        // There, a colon in the name would be read as the line's.
        Some(line) if !path.contains(':') => format!("#orca-native-chat-file={link}:{line}"),
        _ => format!("#orca-native-chat-file-path={link}"),
    }
}

/// The file's name, a link to its `line` with a reply link's menu unless the file is gone. Reports
/// what was asked of the file.
pub(super) fn file_name(
    ui: &mut Ui,
    (path, line): (&str, Option<u64>),
    deleted: bool,
    room: f32,
    cwd: &Path,
) -> Option<FileAction> {
    let p = appearance::palette(ui);
    let font = appearance::activity_font(ui);
    // A folder can be told with a slash behind it.
    let title = match name(path.trim_end_matches(['/', '\\'])) {
        "" => hidden::reveal(path),
        name => hidden::reveal(name),
    };
    let text = controls::truncated(ui, &title, font, p.foreground, room);
    let sense = if deleted {
        Sense::hover()
    } else {
        Sense::click()
    };
    let label = egui::Label::new(text)
        .selectable(false)
        .show_tooltip_when_elided(false)
        .sense(sense);
    let response = ui.add(label).on_hover_ui(|ui| {
        ui.set_max_width(ui.spacing().tooltip_width);
        ui.label(shown((path, line), cwd));
    });
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_description(shown((path, line), cwd));
    });
    if deleted {
        return None;
    }
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_role(egui::accesskit::Role::Link);
        node.set_label(title);
    });
    if response.hovered() || response.has_focus() {
        let (rect, stroke) = (response.rect, (1.0, p.foreground));
        ui.painter().hline(rect.x_range(), rect.bottom(), stroke);
    }
    let mut action = None;
    response.context_menu(|ui| {
        let path = within(path, cwd);
        if message::preview_item(ui, Path::new(&path)) {
            action = Some(FileAction::Preview(link(&path, None)));
            ui.close();
        }
        if controls::menu_item(ui, Icon::Copy, "Copy Path").clicked() {
            action = Some(FileAction::Copy(link(&path, None)));
            ui.close();
        }
    });
    if response.clicked() {
        action = Some(FileAction::Open(link(&within(path, cwd), line)));
    }
    action
}

fn counts(ui: &mut Ui, p: &theme::Palette, added: usize, removed: usize) {
    for (sign, count, ink) in [('+', added, p.git_added), ('-', removed, p.git_deleted)] {
        if count > 0 {
            faint(ui, format!("{sign}{count}"), ink);
        }
    }
}

fn faint(ui: &mut Ui, text: impl Into<String>, ink: egui::Color32) {
    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(ink)).selectable(false));
}

/// The chevron that shows or hides `path`'s diff.
fn chevron(ui: &mut Ui, path: &str, open: bool) -> bool {
    let path = hidden::reveal(path);
    let (icon, label) = if open {
        (Icon::ChevronDown, format!("Hide diff: {path}"))
    } else {
        (Icon::ChevronRight, format!("Show diff: {path}"))
    };
    controls::small_icon_button(ui, icon, &label).clicked()
}

pub(super) fn flip<T: Eq + std::hash::Hash>(set: &mut HashSet<T>, key: T) {
    if !set.remove(&key) {
        set.insert(key);
    }
}

impl EditCards {
    /// The card of the edit at one of a turn's steps. Reports the file asked for.
    pub(super) fn card(
        &mut self,
        ui: &mut Ui,
        card: Card,
        edit: &Edit,
        cwd: &Path,
    ) -> Option<FileAction> {
        let p = appearance::palette(ui);
        let (icon, verb) = match edit.kind {
            Kind::Added => ("FilePlus2", "Added"),
            Kind::Deleted => ("FileMinus2", "Deleted"),
            Kind::Edited => ("FilePen", "Edited"),
        };
        let has_diff = !edit.patch.is_empty();
        let shown = has_diff && self.toggled.contains(&card) != card.1;
        let mut action = None;
        let mut toggle = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (rect, _) = ui.allocate_exact_size(vec2(14.0, 18.0), Sense::hover());
            let mark = egui::Rect::from_center_size(rect.center(), vec2(13.0, 13.0));
            icons::paint(ui.painter(), mark, Icon::named(icon), p.muted_foreground);
            let verb = RichText::new(verb)
                .font(appearance::activity_font(ui))
                .color(p.muted_foreground);
            ui.add(egui::Label::new(verb).selectable(false));
            // Room for the counts, the notice and the two buttons after the name.
            let room = ui.available_width() - if edit.cut { 220.0 } else { 130.0 };
            let deleted = edit.kind == Kind::Deleted;
            action = file_name(ui, (&edit.path, None), deleted, room.max(60.0), cwd);
            counts(ui, &p, edit.added, edit.removed);
            if edit.cut {
                faint(ui, "Diff truncated", p.muted_foreground);
            }
            if has_diff {
                toggle = chevron(ui, &edit.path, shown);
                if controls::small_icon_button(ui, Icon::Copy, "Copy diff").clicked() {
                    // The lines alone, as Orca copies them.
                    let lines = edit.patch.lines().filter(|line| !line.starts_with("@@"));
                    crate::toast::copy(ui.ctx(), lines.collect::<Vec<_>>().join("\n"), "diff");
                }
            }
        });
        if shown {
            let diff = self
                .diffs
                .entry(card.clone())
                .and_modify(|diff| {
                    if !diff.matches_patch(&edit.patch) {
                        *diff = Hunks::new(&edit.patch, &edit.path);
                    }
                })
                .or_insert_with(|| Hunks::new(&edit.patch, &edit.path));
            egui::Frame::new()
                .fill(p.card)
                .stroke((1.0, p.border))
                .corner_radius(8)
                .inner_margin(egui::Margin::symmetric(1, 4))
                .outer_margin(egui::Margin {
                    left: 20,
                    ..Default::default()
                })
                .show(ui, |ui| diff.show(ui, p));
        }
        if toggle {
            self.diffs.remove(&card);
            flip(&mut self.toggled, card);
        }
        action
    }

    /// Lets go of what is laid out again when it is next drawn.
    pub(super) fn release(&mut self) {
        self.diffs = HashMap::new();
        self.rollups = HashMap::new();
    }

    /// The files a finished turn changed, each once however often it was edited. Reports the
    /// file asked for.
    pub(super) fn rollup(&mut self, ui: &mut Ui, turn: &Turn, cwd: &Path) -> Option<FileAction> {
        let mut count = 0;
        edits(&turn.steps, &mut vec![], &mut |_, _| count += 1);
        if count == 0 {
            return None;
        }
        let number = turn.number;
        // Taken out while drawn, since its cards change the rest.
        let rollup = self
            .rollups
            .remove(&number)
            .filter(|rollup| rollup.edits == count)
            .unwrap_or_else(|| Rollup::of(turn, cwd));
        let p = appearance::palette(ui);
        let mut action = None;
        ui.push_id(("changed-files", number), |ui| {
            egui::Frame::new()
                .stroke((1.0, p.border))
                .corner_radius(8)
                .inner_margin(8)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 4.0;
                    // One whole file is its own summary.
                    if rollup.files.len() > 1 || rollup.partial {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let files = rollup.files.len();
                            let plural = if files == 1 { "" } else { "s" };
                            let title = format!("{files} changed file{plural}");
                            faint(ui, title, p.muted_foreground);
                            counts(ui, &p, rollup.added, rollup.removed);
                            if rollup.partial {
                                faint(ui, "Partial diff", p.muted_foreground);
                            }
                        });
                    }
                    let limit = if self.all.contains(&number) {
                        rollup.files.len()
                    } else {
                        SHOWN_FILES
                    };
                    for file in rollup.files.iter().take(limit) {
                        let asked = ui.push_id(&file.full, |ui| self.file(ui, turn, file, cwd));
                        action = asked.inner.or(action.take());
                    }
                    let more = rollup.files.len().saturating_sub(limit);
                    if more > 0
                        && controls::ghost_button(ui, true, &format!("Show {more} more")).clicked()
                    {
                        self.all.insert(number);
                    }
                });
        });
        self.rollups.insert(number, rollup);
        action
    }

    fn file(&mut self, ui: &mut Ui, turn: &Turn, file: &Changed, cwd: &Path) -> Option<FileAction> {
        let p = appearance::palette(ui);
        let key = (turn.number, file.steps[0].clone());
        let shown = self.files.contains(&key);
        let mut action = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (rect, _) = ui.allocate_exact_size(vec2(14.0, 18.0), Sense::hover());
            let mark = egui::Rect::from_center_size(rect.center(), vec2(13.0, 13.0));
            icons::paint(ui.painter(), mark, Icon::File, p.muted_foreground);
            let room = (ui.available_width() - 150.0).max(60.0);
            action = file_name(ui, (&file.path, None), file.deleted, room, cwd);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if file.diff && chevron(ui, &file.path, shown) {
                    flip(&mut self.files, key);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    counts(ui, &p, file.added, file.removed);
                    if file.deleted {
                        faint(ui, "Deleted", p.muted_foreground);
                    }
                    let folder = &file.path[..file.path.len() - name(&file.path).len()];
                    let folder = RichText::new(hidden::reveal(folder));
                    let text = folder.size(12.0).color(p.muted_foreground);
                    ui.add(egui::Label::new(text).truncate().selectable(false));
                });
            });
        });
        if shown {
            for place in &file.steps {
                if let Some(edit) = at(&turn.steps, place) {
                    let asked = ui.push_id(place, |ui| {
                        self.card(ui, ((turn.number, place.clone()), true), edit, cwd)
                    });
                    action = asked.inner.or(action.take());
                }
            }
        }
        action
    }
}

impl Rollup {
    fn of(turn: &Turn, folder: &Path) -> Self {
        let mut all = Self {
            edits: 0,
            added: 0,
            removed: 0,
            // The store keeps a turn's first steps only, so later edits are missing.
            partial: turn.steps.len() >= super::steps::LIMIT || omitted(&turn.steps),
            files: vec![],
        };
        edits(&turn.steps, &mut vec![], &mut |place, edit| {
            all.edits += 1;
            all.added += edit.added;
            all.removed += edit.removed;
            all.partial |= edit.cut;
            // An absolute and a relative spelling are the same file.
            let full = folder.join(&edit.path);
            let at = all.files.iter().position(|file| file.full == full);
            let at = at.unwrap_or_else(|| {
                all.files.push(Changed {
                    path: within(&edit.path, folder),
                    full,
                    added: 0,
                    removed: 0,
                    deleted: false,
                    diff: false,
                    steps: vec![],
                });
                all.files.len() - 1
            });
            let file = &mut all.files[at];
            file.added += edit.added;
            file.removed += edit.removed;
            file.deleted = edit.kind == Kind::Deleted;
            file.diff |= !edit.patch.is_empty();
            file.steps.push(place.clone());
        });
        all
    }
}

#[cfg(test)]
pub(super) mod tests;

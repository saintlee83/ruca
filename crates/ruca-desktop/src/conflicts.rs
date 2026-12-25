//! Orca's Conflict Review tab: the files a merge, rebase or cherry-pick left conflicted, each
//! conflict with its two sides, settled one at a time.

use crate::controls;
use crate::theme;
use eframe::egui::{self, RichText, Ui};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};
mod navigation;
pub(crate) use navigation::editor_navigation;

use crate::{document::Document, job::Job};
use cap_std::fs::Dir;
use ruca_workspace::Store;
use ruca_workspace::index::conflict::{Resolution, Unmerged, resolve, unmerged};

/// One conflict of a file: the lines it spans, and its current and incoming sides.
#[derive(Clone, Debug, PartialEq)]
pub struct Region {
    pub start: usize,
    pub end: usize,
    pub current: String,
    pub incoming: String,
}

/// The conflicts marked in a file's text, by its lines.
pub fn regions(text: &str) -> Vec<Region> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut found = vec![];
    let mut at = 0;
    while at < lines.len() {
        if !lines[at].starts_with("<<<<<<<") {
            at += 1;
            continue;
        }
        let start = at;
        let (mut current, mut incoming, mut side) = (String::new(), String::new(), 0);
        at += 1;
        let width = lines[start].bytes().take_while(|b| *b == b'<').count();
        // Git uses wider markers when file contents can contain shorter
        // marker-like lines. Only a marker of this block's width is syntax.
        let marker = |line: &str, byte| line.bytes().take_while(|b| *b == byte).count() == width;
        while at < lines.len() && !marker(lines[at], b'>') && !marker(lines[at], b'<') {
            let line = lines[at];
            if side == 0 && marker(line, b'|') {
                side = 2;
            } else if side != 1
                && marker(line, b'=')
                && line.trim_end_matches(['\r', '\n']).len() == width
            {
                side = 1;
            } else if side == 0 {
                current.push_str(line);
            } else if side == 1 {
                incoming.push_str(line);
            }
            at += 1;
        }
        if at < lines.len() && marker(lines[at], b'<') {
            continue;
        }
        if at < lines.len() && side == 1 {
            found.push(Region {
                start,
                end: at,
                current,
                incoming,
            });
        }
        at += 1;
    }
    found
}

/// What a conflict is settled with.
#[derive(Clone, Copy)]
pub enum Take {
    Current,
    Incoming,
    Both,
}

/// The text with one conflict settled.
pub fn settle(text: &str, region: &Region, take: Take) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let kept = match take {
        Take::Current => region.current.clone(),
        Take::Incoming => region.incoming.clone(),
        Take::Both => format!("{}{}", region.current, region.incoming),
    };
    let mut out: String = lines[..region.start].concat();
    out.push_str(&kept);
    out.push_str(&lines[region.end + 1..].concat());
    out
}

/// The conflicted file on the page, as it was when it was read.
#[derive(Clone, PartialEq)]
struct Shown {
    path: String,
    /// None once Git no longer has it as unmerged.
    conflict: Option<Unmerged>,
    /// Its text and conflicts, or why there are none to show.
    text: Result<(String, Vec<Region>), String>,
    /// Conflict markers are left in it, also those that close no conflict.
    marked: bool,
    /// The worktree has it, and as a regular file, which the editor can open.
    present: bool,
    regular: bool,
}

/// The most of a file that is not shown as text which is searched for conflict markers.
const SEARCHED: usize = 64 * 1024 * 1024;

impl Shown {
    fn read(worktree: &Path, path: &str, conflict: Option<&Unmerged>) -> io::Result<Self> {
        let mut shown = Self {
            path: path.to_owned(),
            conflict: conflict.cloned(),
            text: Err(String::new()),
            marked: false,
            present: false,
            regular: false,
        };
        if !ruca_workspace::comparison::file::valid_path(path) {
            shown.text = Err(
                "Ruca cannot open a file of this name. Settle it with Git in a terminal.".into(),
            );
            return Ok(shown);
        }
        if conflict.is_some_and(|conflict| conflict.submodule) {
            shown.text = Err("This conflict is about a submodule, which Ruca cannot settle. In a terminal, check out the commit to keep inside it, then run git add for it, or remove it with git rm.".into());
            return Ok(shown);
        }
        let root = Dir::open_ambient_dir(worktree, cap_std::ambient_authority())?;
        let meta = match root.symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) => {
                use io::ErrorKind::{NotADirectory, NotFound};
                shown.text = Err(if !matches!(error.kind(), NotFound | NotADirectory) {
                    (shown.present, shown.marked) = (true, true);
                    error.to_string()
                } else if conflict.is_none() {
                    "This file was deleted.".into()
                } else if shown.choices().next().is_some() {
                    "This file is not in the workspace.".into()
                } else {
                    "This file is not in the workspace. To settle the conflict, put it back, or remove it with git rm in a terminal.".into()
                });
                return Ok(shown);
            }
        };
        shown.regular = meta.is_file();
        shown.present = shown.regular || meta.is_symlink();
        // Use the editor's regular-file, encoding and disk identity checks.
        shown.text = match Document::open(&root, path.into()) {
            Ok(document) => {
                let found = regions(&document.text);
                shown.marked = !found.is_empty() || navigation::incomplete(&document.text);
                Ok((document.text, found))
            }
            Err(_) if meta.is_symlink() => {
                Err("This is a link, which has no text to compare.".into())
            }
            Err(_) if meta.is_dir() => Err("A folder is now where this file was.".into()),
            Err(error) => {
                if shown.regular {
                    // What cannot be searched may have them.
                    shown.marked = crate::document::read_file(&root, Path::new(path), SEARCHED)
                        .map_or(true, |bytes| {
                            let mut lines = bytes.split(|byte| *byte == b'\n');
                            lines.any(|l| l.starts_with(b"<<<<<<<") || l.starts_with(b">>>>>>>"))
                        });
                }
                Err(error.to_string())
            }
        };
        Ok(shown)
    }

    /// How the conflict can be settled with the file as it stands.
    fn choices(&self) -> impl Iterator<Item = (&'static str, Resolution)> {
        let conflict = self.conflict.as_ref().filter(|conflict| {
            !conflict.submodule && ruca_workspace::comparison::file::valid_path(&self.path)
        });
        let (code, present, marked) = (conflict.map(|c| c.code), self.present, self.marked);
        [
            ("Mark resolved", Resolution::MarkResolved),
            ("Keep file", Resolution::KeepFile),
            ("Keep deleted", Resolution::KeepDeletion),
        ]
        .into_iter()
        .filter(move |(_, choice)| {
            code.is_some_and(|code| choice.allowed_for(code, present))
                && (!marked || *choice == Resolution::KeepDeletion)
        })
    }

    /// What there is to decide about a file without conflicts in its text.
    fn hint(&self) -> &'static str {
        let conflict = self
            .conflict
            .as_ref()
            .filter(|conflict| !conflict.submodule);
        match conflict.map(|conflict| conflict.code) {
            Some("DU") => {
                "Your side deleted this file and the other changed it. Decide whether to restore it."
            }
            Some("UD") => {
                "The other side deleted this file and yours changed it. Decide whether to keep it."
            }
            Some("DD") => "Both sides deleted or renamed this file.",
            Some("AU" | "UA") => {
                "Only one side has a file of this name, often after a rename. Review whether to keep it."
            }
            Some("UU" | "AA") if self.text.is_err() && self.present && !self.marked => {
                "Git could not combine the two sides. Marking this resolved keeps the file as it is now in the workspace."
            }
            _ if self.text.is_ok() && !self.marked => "No conflict markers are left in this file.",
            _ => "",
        }
    }
}

/// What one look at the worktree found.
struct Look {
    now: BTreeMap<String, Unmerged>,
    shown: Option<Shown>,
}

impl Look {
    fn take(worktree: &Path, selected: Option<String>) -> io::Result<Self> {
        let now = unmerged(worktree)?;
        let path = selected.or_else(|| now.keys().next().cloned());
        let shown = path.map(|path| Shown::read(worktree, &path, now.get(&path)));
        Ok(Self {
            shown: shown.transpose()?,
            now,
        })
    }
}

/// What a press asks to be done with the file on the page.
enum Act {
    Settle(Region, Take),
    Resolve(Resolution),
}

impl Act {
    /// Does it if the worktree still has what was on the page.
    fn run(self, store: &Store, worktree: &Path, shown: &Shown) -> io::Result<()> {
        let changed = || {
            io::Error::other(
                "The file or its conflict changed since it was shown. Nothing was done. Look at it again.",
            )
        };
        let now = unmerged(worktree)?;
        if Shown::read(worktree, &shown.path, now.get(&shown.path))? != *shown {
            return Err(changed());
        }
        match (self, &shown.text) {
            (Self::Resolve(choice), _) => resolve(store, worktree, Path::new(&shown.path), choice),
            (Self::Settle(region, take), Ok((text, _))) => {
                let root = Dir::open_ambient_dir(worktree, cap_std::ambient_authority())?;
                let mut document = Document::open(&root, PathBuf::from(&shown.path))?;
                if document.text != *text {
                    return Err(changed());
                }
                document.text = settle(text, &region, take);
                document.save(&root)
            }
            (Self::Settle(..), Err(_)) => Err(changed()),
        }
    }
}

/// What the tab asks the window for.
pub enum Ask {
    Open(PathBuf),
    /// The worktree or its index changed.
    Changed,
}

/// How an act went, then the look taken after it. A read alone has no act.
type Read = (Option<io::Result<()>>, io::Result<Look>);

/// The review of one worktree: every file found conflicted since it was opened, and which
/// one is on the page.
pub struct ConflictReview {
    worktree: PathBuf,
    /// The two letters Git gave each file last, and whether it is still conflicted.
    files: BTreeMap<String, (&'static str, bool)>,
    /// None until the worktree was read once.
    read_at: Option<String>,
    shown: Option<Shown>,
    selected: Option<String>,
    /// Why the last act failed, and why the worktree could not be read.
    failed: Option<String>,
    unread: Option<String>,
    job: Option<Job<Read>>,
    /// The job changes the worktree, so nothing takes its place.
    acting: bool,
    /// The worktree changed since the job began, so it is read again after it.
    outdated: bool,
    /// The frame this was last drawn in, and the state of the worktree it was drawn for.
    drawn: Option<(u64, u64)>,
}

impl ConflictReview {
    pub fn open(worktree: &Path) -> Self {
        Self {
            worktree: worktree.to_owned(),
            files: BTreeMap::new(),
            read_at: None,
            shown: None,
            selected: None,
            failed: None,
            unread: None,
            job: None,
            acting: false,
            outdated: false,
            drawn: None,
        }
    }

    pub fn acting(&self) -> bool {
        self.acting
    }

    /// Reads the worktree again. A read still under way is of an older state: it is dropped.
    fn refresh(&mut self, ctx: &egui::Context) {
        self.outdated = self.acting;
        if !self.acting {
            let (worktree, selected) = (self.worktree.clone(), self.selected.clone());
            self.job = Some(Job::start(ctx, move || {
                Ok((None, Look::take(&worktree, selected)))
            }));
        }
    }

    fn act(&mut self, ctx: &egui::Context, store: &Store, act: Act) {
        let Some(shown) = self.shown.clone().filter(|_| !self.acting) else {
            return;
        };
        self.acting = true;
        self.failed = None;
        let (store, worktree, selected) =
            (store.clone(), self.worktree.clone(), self.selected.clone());
        self.job = Some(Job::start(ctx, move || {
            let done = act.run(&store, &worktree, &shown);
            Ok((Some(done), Look::take(&worktree, selected)))
        }));
    }

    /// Takes in what the job found. Tells whether it changed the worktree.
    fn poll(&mut self, ctx: &egui::Context) -> bool {
        let Some(result) = self.job.as_ref().and_then(Job::poll) else {
            return false;
        };
        self.job = None;
        self.acting = false;
        let (done, look) = result.unwrap_or_else(|error| (None, Err(error)));
        let changed = matches!(done, Some(Ok(())));
        self.failed = match done {
            Some(done) => done.err().map(|error| error.to_string()),
            None => self.failed.take(),
        };
        match look {
            Ok(look) => {
                self.unread = None;
                for (_, live) in self.files.values_mut() {
                    *live = false;
                }
                let now = look.now.into_iter();
                (self.files).extend(now.map(|(path, conflict)| (path, (conflict.code, true))));
                if self.selected.is_none() {
                    self.selected = look.shown.as_ref().map(|shown| shown.path.clone());
                }
                self.shown = look.shown;
                let secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                self.read_at = Some(format!("{:02}:{:02}", secs / 3600 % 24, secs / 60 % 60));
            }
            Err(error) => self.unread = Some(format!("Could not read the conflicts. {error}")),
        }
        if self.outdated {
            self.refresh(ctx);
        }
        changed
    }

    /// Draws the tab. `state` changes when something in the worktree did, which is then read
    /// again, as it is when the tab comes back into view.
    pub fn show(&mut self, ui: &mut Ui, store: &Store, state: u64) -> Option<Ask> {
        let p = theme::palette(ui.ctx());
        let mut ask = None;
        if self.poll(ui.ctx()) {
            ask = Some(Ask::Changed);
            if let Some(shown) = &self.shown {
                let place = egui::Id::new(("conflict-review", &self.worktree, &shown.path));
                ui.data_mut(|d| d.remove::<usize>(place));
            }
        }
        let frame = ui.ctx().cumulative_frame_nr();
        let current = |(at, of): (u64, u64)| frame.saturating_sub(at) <= 1 && of == state;
        if !self.drawn.is_some_and(current) {
            // A worktree that changes all the time must not keep a slow read from ending.
            self.outdated = self.job.is_some();
            if !self.outdated {
                self.refresh(ui.ctx());
            }
        }
        self.drawn = Some((frame, state));
        let unresolved = self.files.values().filter(|(_, live)| *live).count();
        let refresh = controls::toolbar(ui, p.card, |ui| {
            if let Some(at) = &self.read_at {
                ui.label(RichText::new(format!("{unresolved} unresolved conflicts")).strong());
                ui.label(RichText::new(format!("Snapshot captured at {at} UTC.")).weak());
            }
            ui.button("Refresh").clicked()
        });
        if refresh {
            self.failed = None;
            self.refresh(ui.ctx());
        }
        for error in self.failed.iter().chain(&self.unread) {
            ui.colored_label(p.destructive, error);
        }
        if self.read_at.is_none() {
            if self.unread.is_none() {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| ui.spinner());
            }
            return ask;
        }
        if unresolved == 0 && self.unread.is_none() {
            controls::empty_state(ui, "All conflicts resolved");
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(
                        "This review snapshot no longer has any live unresolved conflicts.",
                    )
                    .weak(),
                );
            });
        }
        let mut chosen = None;
        egui::SidePanel::left(ui.id().with("conflict-files"))
            .default_width(220.0)
            .show_inside(ui, |ui| {
                ui.label(RichText::new("Files").strong());
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (title, live) in [("Unresolved", true), ("Resolved", false)] {
                            let mut shown = (self.files.iter())
                                .filter(|(_, (_, now))| *now == live)
                                .peekable();
                            if shown.peek().is_none() {
                                continue;
                            }
                            ui.label(RichText::new(title).size(11.0).weak());
                            for (path, (code, _)) in shown {
                                let picked = self.selected.as_ref() == Some(path);
                                let kind = crate::recipes::conflict_kind(code);
                                let label = format!("{path}  ·  {kind}");
                                if ui.selectable_label(picked, label).clicked() {
                                    chosen = Some(path.clone());
                                }
                            }
                        }
                    });
            });
        if let Some(path) = chosen {
            self.selected = Some(path);
            self.failed = None;
            self.refresh(ui.ctx());
        }
        let Some(shown) = (self.shown.as_ref()).filter(|s| self.selected.as_ref() == Some(&s.path))
        else {
            if self.job.is_some() && self.selected.is_some() {
                ui.vertical_centered(|ui| ui.spinner());
            }
            return ask;
        };
        let path = &shown.path;
        let none = vec![];
        let found = shown.text.as_ref().map_or(&none, |(_, found)| found);
        let mut act = None;
        let navigation = egui::Id::new(("conflict-review", &self.worktree, path));
        let mut jump = None;
        let mut selected = None;
        let ready = !self.acting;
        ui.horizontal_wrapped(|ui| {
            (selected, jump) = navigation::buttons(ui, navigation, found.len());
            if shown.regular && ui.button("Open file").clicked() {
                ask = Some(Ask::Open(PathBuf::from(path)));
            }
            ui.add(egui::Label::new(RichText::new(path).monospace()).truncate())
                .on_hover_text(path);
        });
        if shown.conflict.is_some() && shown.marked && found.is_empty() {
            ui.colored_label(
                p.destructive,
                if shown.text.is_ok() {
                    "Incomplete conflict markers. Open the file to finish resolving it."
                } else {
                    "This file may hold conflict markers. Settle them in a program that can edit it, then run git add for it in a terminal."
                },
            );
        }
        ui.horizontal_wrapped(|ui| {
            for (label, choice) in shown.choices() {
                if ui.add_enabled(ready, egui::Button::new(label)).clicked() {
                    act = Some(Act::Resolve(choice));
                }
            }
        });
        egui::ScrollArea::vertical()
            .id_salt(("conflicts", path))
            .show(ui, |ui| {
                if let Err(why) = &shown.text {
                    ui.label(RichText::new(why).weak());
                }
                if found.is_empty() && !shown.hint().is_empty() {
                    ui.label(RichText::new(shown.hint()).weak());
                }
                for (index, region) in found.iter().enumerate() {
                    let frame = egui::Frame::new()
                        .stroke(if Some(index) == selected {
                            egui::Stroke::new(1.5, p.primary)
                        } else {
                            p.hairline()
                        })
                        .corner_radius(6)
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "Conflict {} of {}",
                                        index + 1,
                                        found.len()
                                    ))
                                    .strong(),
                                );
                                for (label, take) in [
                                    ("Accept Current", Take::Current),
                                    ("Accept Incoming", Take::Incoming),
                                    ("Accept Both", Take::Both),
                                ] {
                                    if ui.add_enabled(ready, egui::Button::new(label)).clicked() {
                                        act = Some(Act::Settle(region.clone(), take));
                                    }
                                }
                            });
                            ui.label(RichText::new("Current").size(11.0).color(p.git_added));
                            ui.label(RichText::new(region.current.trim_end()).monospace());
                            ui.label(RichText::new("Incoming").size(11.0).color(p.link));
                            ui.label(RichText::new(region.incoming.trim_end()).monospace());
                        });
                    if Some(index) == jump {
                        let mut header = frame.response.rect;
                        header.set_height(28.);
                        ui.scroll_to_rect(header, Some(egui::Align::Min));
                    }
                    ui.add_space(6.0);
                }
            });
        if let Some(act) = act {
            self.act(ui.ctx(), store, act);
        }
        ask
    }
}

#[cfg(test)]
pub(crate) mod tests;
